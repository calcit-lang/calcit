//! SemVer compatibility analysis between two Calcit Snapshots (`calcit analyze api-diff`).
//!
//! Compares public namespaces, definitions, schemas (including arity, parameter/return
//! variance, and `:features` on functions and callbacks), nominal declarations
//! (`defstruct`, `defenum`, `deftrait`, `defunion`, `deftype`), and `defimpl` blocks,
//! classifying each change as `breaking`, `additive`, or `patch`.

use calcit_core::calcit::{CalcitFnTypeAnnotation, CalcitTypeAnnotation};
use calcit_core::snapshot::{self, CodeEntry, FileInSnapShot, Snapshot};
use cirru_edn::EdnTag;
use cirru_parser::Cirru;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// SemVer compatibility severity of a single API change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApiChangeSeverity {
  Breaking,
  Additive,
  Patch,
}

impl ApiChangeSeverity {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Breaking => "breaking",
      Self::Additive => "additive",
      Self::Patch => "patch",
    }
  }
}

/// Overall compatibility level across all detected changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompatibilityLevel {
  Breaking,
  Additive,
  Patch,
  None,
}

impl CompatibilityLevel {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Breaking => "breaking",
      Self::Additive => "additive",
      Self::Patch => "patch",
      Self::None => "none",
    }
  }

  /// Standard SemVer (`>= 1.0.0`) recommended version bump.
  pub fn recommended_bump(self) -> &'static str {
    match self {
      Self::Breaking => "major",
      Self::Additive => "minor",
      Self::Patch => "patch",
      Self::None => "none",
    }
  }

  /// Pre-1.0 SemVer (`0.y.z`, matching `caps 0.2.0` rules): breaking -> minor, additive/patch -> patch.
  pub fn pre_1_0_bump(self) -> &'static str {
    match self {
      Self::Breaking => "minor",
      Self::Additive | Self::Patch => "patch",
      Self::None => "none",
    }
  }
}

/// One classified public API or implementation change between two Snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiChange {
  pub severity: ApiChangeSeverity,
  pub kind: String,
  pub target: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub before: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub after: Option<String>,
  pub reason: String,
}

/// Summary counts of changes by severity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ApiDiffSummary {
  pub breaking: usize,
  pub additive: usize,
  pub patch: usize,
  pub total: usize,
}

/// Full structured result of `calcit analyze api-diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiDiffReport {
  pub base_snapshot: String,
  pub target_snapshot: String,
  pub base_package: String,
  pub target_package: String,
  pub compatibility: CompatibilityLevel,
  pub recommended_bump: String,
  pub pre_1_0_bump: String,
  pub summary: ApiDiffSummary,
  pub changes: Vec<ApiChange>,
}

/// Load a Snapshot from disk without requiring Git or full program preprocessing.
/// When `allow_historical` is true (used for the read-only base Snapshot), retired
/// Snapshot storage formats are normalized in memory just like `program-diff`.
pub fn load_snapshot_from_path(path: &str, allow_historical: bool) -> Result<Snapshot, String> {
  let content = fs::read_to_string(path).map_err(|err| format!("Failed to read Snapshot `{path}`: {err}"))?;
  if allow_historical {
    crate::program_diff::parse_historical_snapshot(&content, path, path)
  } else {
    crate::program_diff::parse_snapshot(&content, path, path)
  }
}

/// Compare two Snapshot files on disk and produce a SemVer compatibility report.
pub fn analyze_api_diff_files(base_path: &str, target_path: &str) -> Result<ApiDiffReport, String> {
  if !Path::new(base_path).exists() {
    return Err(format!("Base Snapshot file not found: `{base_path}`"));
  }
  if !Path::new(target_path).exists() {
    return Err(format!("Target Snapshot file not found: `{target_path}`"));
  }
  let base = load_snapshot_from_path(base_path, true)?;
  let target = load_snapshot_from_path(target_path, false)?;
  Ok(compare_snapshots(&base, &target, base_path, target_path))
}

/// Compare two in-memory Snapshots and produce a SemVer compatibility report.
pub fn compare_snapshots(base: &Snapshot, target: &Snapshot, base_label: &str, target_label: &str) -> ApiDiffReport {
  let mut changes = Vec::new();

  let mut namespaces = BTreeSet::new();
  for ns in base.files.keys().chain(target.files.keys()) {
    if !is_excluded_namespace(ns) {
      namespaces.insert(ns.clone());
    }
  }

  for ns in namespaces {
    match (base.files.get(&ns), target.files.get(&ns)) {
      (Some(old_file), None) => {
        let public_count = count_public_defs(old_file);
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "namespace-removed".to_owned(),
          target: ns.clone(),
          before: Some(format!("{public_count} public definition(s)")),
          after: None,
          reason: format!("Public namespace `{ns}` was removed."),
        });
      }
      (None, Some(new_file)) => {
        let public_count = count_public_defs(new_file);
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Additive,
          kind: "namespace-added".to_owned(),
          target: ns.clone(),
          before: None,
          after: Some(format!("{public_count} public definition(s)")),
          reason: format!("New public namespace `{ns}` was added."),
        });
      }
      (Some(old_file), Some(new_file)) => {
        compare_namespace(&ns, old_file, new_file, &mut changes);
      }
      (None, None) => {}
    }
  }

  let mut summary = ApiDiffSummary::default();
  for change in &changes {
    match change.severity {
      ApiChangeSeverity::Breaking => summary.breaking += 1,
      ApiChangeSeverity::Additive => summary.additive += 1,
      ApiChangeSeverity::Patch => summary.patch += 1,
    }
  }
  summary.total = changes.len();

  let compatibility = if summary.breaking > 0 {
    CompatibilityLevel::Breaking
  } else if summary.additive > 0 {
    CompatibilityLevel::Additive
  } else if summary.patch > 0 {
    CompatibilityLevel::Patch
  } else {
    CompatibilityLevel::None
  };

  ApiDiffReport {
    base_snapshot: base_label.to_owned(),
    target_snapshot: target_label.to_owned(),
    base_package: base.package.clone(),
    target_package: target.package.clone(),
    compatibility,
    recommended_bump: compatibility.recommended_bump().to_owned(),
    pre_1_0_bump: compatibility.pre_1_0_bump().to_owned(),
    summary,
    changes,
  }
}

/// Render an `ApiDiffReport` in Markdown-compatible human format.
pub fn format_api_diff_human(report: &ApiDiffReport) -> String {
  let mut out = String::new();
  out.push_str("# API Diff\n\n");
  out.push_str(&format!("- Base: `{}` (package `{}`)\n", report.base_snapshot, report.base_package));
  out.push_str(&format!(
    "- Target: `{}` (package `{}`)\n",
    report.target_snapshot, report.target_package
  ));
  out.push_str(&format!("- Compatibility: **{}**\n", report.compatibility.as_str()));
  out.push_str(&format!("- Recommended bump (>=1.0): `{}`\n", report.recommended_bump));
  out.push_str(&format!("- Pre-1.0 bump (0.y.z): `{}`\n", report.pre_1_0_bump));
  out.push_str(&format!(
    "- Changes: {} total ({} breaking, {} additive, {} patch)\n",
    report.summary.total, report.summary.breaking, report.summary.additive, report.summary.patch
  ));

  if report.changes.is_empty() {
    out.push_str("\nNo public API or implementation changes detected.\n");
    return out;
  }

  for (severity, heading) in [
    (ApiChangeSeverity::Breaking, "Breaking Changes"),
    (ApiChangeSeverity::Additive, "Additive Changes"),
    (ApiChangeSeverity::Patch, "Patch Changes"),
  ] {
    let items: Vec<&ApiChange> = report.changes.iter().filter(|c| c.severity == severity).collect();
    if items.is_empty() {
      continue;
    }
    out.push_str(&format!("\n## {heading} ({})\n\n", items.len()));
    for item in items {
      out.push_str(&format!("- `{}` [`{}`]: {}\n", item.target, item.kind, item.reason));
      match (&item.before, &item.after) {
        (Some(before), Some(after)) => {
          out.push_str(&format!("  - before: `{before}`\n"));
          out.push_str(&format!("  - after: `{after}`\n"));
        }
        (Some(before), None) => {
          out.push_str(&format!("  - before: `{before}`\n"));
        }
        (None, Some(after)) => {
          out.push_str(&format!("  - after: `{after}`\n"));
        }
        (None, None) => {}
      }
    }
  }

  out
}

fn is_excluded_namespace(ns: &str) -> bool {
  if ns.ends_with(".$meta") {
    return true;
  }
  ns.split('.').any(|segment| {
    matches!(segment, "test" | "tests") || segment.starts_with("test-") || segment.ends_with("-test") || segment.ends_with("-tests")
  })
}

fn is_private_definition(entry: &CodeEntry) -> bool {
  entry
    .tags
    .iter()
    .any(|tag| matches!(tag.ref_str(), "private" | "internal" | "test"))
}

fn is_defimpl_entry(entry: &CodeEntry) -> bool {
  code_head(&entry.code) == Some("defimpl")
}

fn count_public_defs(file: &FileInSnapShot) -> usize {
  file.defs.values().filter(|entry| !is_private_definition(entry)).count()
}

fn compare_namespace(ns: &str, old_file: &FileInSnapShot, new_file: &FileInSnapShot, changes: &mut Vec<ApiChange>) {
  if old_file.ns != new_file.ns {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Patch,
      kind: "namespace-metadata-changed".to_owned(),
      target: ns.to_owned(),
      before: None,
      after: None,
      reason: format!("Namespace header or documentation in `{ns}` changed."),
    });
  }

  // Separate `defimpl` entries from named definitions so canonicalizing opaque
  // `defimpl` keys (e.g. `%A` -> `impl:Foo:Bar`) is matched by `(receiver, trait)`.
  let mut old_named: BTreeMap<&str, &CodeEntry> = BTreeMap::new();
  let mut new_named: BTreeMap<&str, &CodeEntry> = BTreeMap::new();
  let mut old_impls: BTreeMap<(String, String), (&str, &CodeEntry)> = BTreeMap::new();
  let mut new_impls: BTreeMap<(String, String), (&str, &CodeEntry)> = BTreeMap::new();

  for (name, entry) in &old_file.defs {
    if is_defimpl_entry(entry)
      && let Some(key) = extract_defimpl_identity(&entry.code)
    {
      old_impls.insert(key, (name.as_str(), entry));
      continue;
    }
    old_named.insert(name.as_str(), entry);
  }
  for (name, entry) in &new_file.defs {
    if is_defimpl_entry(entry)
      && let Some(key) = extract_defimpl_identity(&entry.code)
    {
      new_impls.insert(key, (name.as_str(), entry));
      continue;
    }
    new_named.insert(name.as_str(), entry);
  }

  let mut def_names = BTreeSet::new();
  def_names.extend(old_named.keys().copied());
  def_names.extend(new_named.keys().copied());

  for def_name in def_names {
    let target_id = format!("{ns}/{def_name}");
    match (old_named.get(def_name).copied(), new_named.get(def_name).copied()) {
      (Some(old_entry), None) => {
        if is_private_definition(old_entry) {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Patch,
            kind: "private-definition-removed".to_owned(),
            target: target_id.clone(),
            before: Some(summarize_definition_contract(old_entry)),
            after: None,
            reason: format!("Private definition `{target_id}` was removed."),
          });
        } else {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "definition-removed".to_owned(),
            target: target_id.clone(),
            before: Some(summarize_definition_contract(old_entry)),
            after: None,
            reason: format!("Public definition `{target_id}` was removed."),
          });
        }
      }
      (None, Some(new_entry)) => {
        if is_private_definition(new_entry) {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Patch,
            kind: "private-definition-added".to_owned(),
            target: target_id.clone(),
            before: None,
            after: Some(summarize_definition_contract(new_entry)),
            reason: format!("Private definition `{target_id}` was added."),
          });
        } else {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Additive,
            kind: "definition-added".to_owned(),
            target: target_id.clone(),
            before: None,
            after: Some(summarize_definition_contract(new_entry)),
            reason: format!("New public definition `{target_id}` was added."),
          });
        }
      }
      (Some(old_entry), Some(new_entry)) => match (is_private_definition(old_entry), is_private_definition(new_entry)) {
        (true, true) => {
          if old_entry != new_entry {
            changes.push(ApiChange {
              severity: ApiChangeSeverity::Patch,
              kind: "private-definition-changed".to_owned(),
              target: target_id.clone(),
              before: None,
              after: None,
              reason: format!("Private definition `{target_id}` was modified."),
            });
          }
        }
        (false, true) => {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "definition-made-private".to_owned(),
            target: target_id.clone(),
            before: Some("public".to_owned()),
            after: Some("private".to_owned()),
            reason: format!("Public definition `{target_id}` was marked private."),
          });
        }
        (true, false) => {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Additive,
            kind: "definition-made-public".to_owned(),
            target: target_id.clone(),
            before: Some("private".to_owned()),
            after: Some("public".to_owned()),
            reason: format!("Private definition `{target_id}` was exposed as public."),
          });
        }
        (false, false) => {
          compare_public_definition(&target_id, old_entry, new_entry, changes);
        }
      },
      (None, None) => {}
    }
  }

  // Compare `defimpl` blocks by `(receiver, trait)`.
  let mut impl_keys = BTreeSet::new();
  impl_keys.extend(old_impls.keys().cloned());
  impl_keys.extend(new_impls.keys().cloned());

  for key in impl_keys {
    let (receiver, trait_name) = &key;
    let target_id = format!("{ns}/defimpl:{receiver}:{trait_name}");
    match (old_impls.get(&key), new_impls.get(&key)) {
      (Some((_, old_entry)), None) => {
        if is_private_definition(old_entry) {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Patch,
            kind: "private-impl-removed".to_owned(),
            target: target_id,
            before: Some(format!("defimpl {receiver} {trait_name}")),
            after: None,
            reason: format!("Private trait implementation `{receiver}` for `{trait_name}` was removed."),
          });
        } else {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "impl-removed".to_owned(),
            target: target_id,
            before: Some(format!("defimpl {receiver} {trait_name}")),
            after: None,
            reason: format!("Trait implementation of `{trait_name}` for `{receiver}` was removed."),
          });
        }
      }
      (None, Some((_, new_entry))) => {
        if is_private_definition(new_entry) {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Patch,
            kind: "private-impl-added".to_owned(),
            target: target_id,
            before: None,
            after: Some(format!("defimpl {receiver} {trait_name}")),
            reason: format!("Private trait implementation `{receiver}` for `{trait_name}` was added."),
          });
        } else {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Additive,
            kind: "impl-added".to_owned(),
            target: target_id,
            before: None,
            after: Some(format!("defimpl {receiver} {trait_name}")),
            reason: format!("New trait implementation of `{trait_name}` for `{receiver}` was added."),
          });
        }
      }
      (Some((_, old_entry)), Some((_, new_entry))) => {
        if old_entry != new_entry {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Patch,
            kind: "impl-changed".to_owned(),
            target: target_id,
            before: None,
            after: None,
            reason: format!("Trait implementation body of `{trait_name}` for `{receiver}` changed."),
          });
        }
      }
      (None, None) => {}
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DefKind {
  Struct,
  Enum,
  Trait,
  Union,
  TypeAlias,
  Macro,
  ValueOrFn,
}

impl DefKind {
  fn as_str(self) -> &'static str {
    match self {
      Self::Struct => "defstruct",
      Self::Enum => "defenum",
      Self::Trait => "deftrait",
      Self::Union => "defunion",
      Self::TypeAlias => "deftype",
      Self::Macro => "defmacro",
      Self::ValueOrFn => "value/fn",
    }
  }
}

fn classify_def_kind(entry: &CodeEntry) -> DefKind {
  match code_head(&entry.code) {
    Some("defstruct") => DefKind::Struct,
    Some("defenum") => DefKind::Enum,
    Some("deftrait" | "defexternal") => DefKind::Trait,
    Some("defunion" | "defexternal-union") => DefKind::Union,
    Some("deftype") => DefKind::TypeAlias,
    Some("defmacro") => DefKind::Macro,
    _ => DefKind::ValueOrFn,
  }
}

fn compare_public_definition(target_id: &str, old_entry: &CodeEntry, new_entry: &CodeEntry, changes: &mut Vec<ApiChange>) {
  if old_entry == new_entry {
    return;
  }

  let before_len = changes.len();
  let old_kind = classify_def_kind(old_entry);
  let new_kind = classify_def_kind(new_entry);

  if old_kind != new_kind {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "definition-kind-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(old_kind.as_str().to_owned()),
      after: Some(new_kind.as_str().to_owned()),
      reason: format!(
        "Public definition `{target_id}` changed kind from `{}` to `{}`.",
        old_kind.as_str(),
        new_kind.as_str()
      ),
    });
    return;
  }

  match old_kind {
    DefKind::Struct => compare_defstruct(target_id, &old_entry.code, &new_entry.code, changes),
    DefKind::Enum => compare_defenum(target_id, &old_entry.code, &new_entry.code, changes),
    DefKind::Trait => compare_deftrait(target_id, &old_entry.code, &new_entry.code, changes),
    DefKind::Union => compare_defunion(target_id, &old_entry.code, &new_entry.code, changes),
    DefKind::TypeAlias => compare_deftype(target_id, &old_entry.code, &new_entry.code, changes),
    DefKind::Macro | DefKind::ValueOrFn => {
      compare_schema_and_arity(target_id, old_entry, new_entry, changes);
    }
  }

  // If no breaking or additive contract change was emitted, classify the remaining
  // diff as a patch (body-only, doc-only, or metadata/test/example-only change).
  if changes.len() == before_len {
    if old_entry.code != new_entry.code {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Patch,
        kind: "body-changed".to_owned(),
        target: target_id.to_owned(),
        before: None,
        after: None,
        reason: format!("Implementation body of `{target_id}` changed with identical public signature."),
      });
    } else if old_entry.doc != new_entry.doc {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Patch,
        kind: "doc-changed".to_owned(),
        target: target_id.to_owned(),
        before: None,
        after: None,
        reason: format!("Documentation of `{target_id}` changed."),
      });
    } else {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Patch,
        kind: "metadata-changed".to_owned(),
        target: target_id.to_owned(),
        before: None,
        after: None,
        reason: format!("Metadata, examples, or tests of `{target_id}` changed."),
      });
    }
  }
}

// ---------------------------------------------------------------------------
// Schema & Arity Comparison
// ---------------------------------------------------------------------------

fn compare_schema_and_arity(target_id: &str, old_entry: &CodeEntry, new_entry: &CodeEntry, changes: &mut Vec<ApiChange>) {
  let old_missing = snapshot::schema_annotation_is_missing(&old_entry.schema);
  let new_missing = snapshot::schema_annotation_is_missing(&new_entry.schema);

  if old_missing && new_missing {
    // Neither has an explicit schema; still check parameter arity from `defn`/`defmacro`/`defcomp`.
    if let (Some(old_params), Some(new_params)) = (extract_fn_params(&old_entry.code), extract_fn_params(&new_entry.code)) {
      compare_raw_param_arity(target_id, &old_params, &new_params, changes);
    }
    return;
  }

  if old_entry.schema == new_entry.schema {
    // Same schema; if it's Dynamic, still check raw arity.
    if matches!(old_entry.schema.as_ref(), CalcitTypeAnnotation::Dynamic)
      && let (Some(old_params), Some(new_params)) = (extract_fn_params(&old_entry.code), extract_fn_params(&new_entry.code))
    {
      compare_raw_param_arity(target_id, &old_params, &new_params, changes);
    }
    return;
  }

  match (old_entry.schema.as_ref(), new_entry.schema.as_ref()) {
    (CalcitTypeAnnotation::Fn(old_fn), CalcitTypeAnnotation::Fn(new_fn)) => {
      compare_fn_schema(target_id, old_fn, new_fn, changes);
    }
    (old_ann, new_ann) => {
      // Non-Fn schema change (or Fn <-> non-Fn / Dynamic <-> Fn).
      let old_str = format_type_ann(old_ann);
      let new_str = format_type_ann(new_ann);
      match (old_ann.is_proven_for(new_ann), new_ann.is_proven_for(old_ann)) {
        (true, true) => {}
        (false, true) if !matches!(new_ann, CalcitTypeAnnotation::Fn(_)) => {
          // Value definition narrowed (e.g. Dynamic -> Number): strictly more specific for consumers.
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Additive,
            kind: "schema-value-narrowed".to_owned(),
            target: target_id.to_owned(),
            before: Some(old_str),
            after: Some(new_str),
            reason: format!("Public value `{target_id}` narrowed its type contract."),
          });
        }
        (true, false) => {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "schema-value-widened".to_owned(),
            target: target_id.to_owned(),
            before: Some(old_str),
            after: Some(new_str),
            reason: format!("Public definition `{target_id}` widened its schema contract."),
          });
        }
        _ => {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "schema-changed".to_owned(),
            target: target_id.to_owned(),
            before: Some(old_str),
            after: Some(new_str),
            reason: format!("Public definition `{target_id}` changed its schema incompatibly."),
          });
        }
      }
    }
  }
}

fn compare_fn_schema(target_id: &str, old_fn: &CalcitFnTypeAnnotation, new_fn: &CalcitFnTypeAnnotation, changes: &mut Vec<ApiChange>) {
  if old_fn.fn_kind != new_fn.fn_kind {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "schema-kind-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(format!("{:?}", old_fn.fn_kind).to_lowercase()),
      after: Some(format!("{:?}", new_fn.fn_kind).to_lowercase()),
      reason: format!("Public definition `{target_id}` changed schema kind."),
    });
  }

  if old_fn.generics.len() != new_fn.generics.len() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "schema-generics-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(format_generics(&old_fn.generics)),
      after: Some(format_generics(&new_fn.generics)),
      reason: format!("Generic parameter count of `{target_id}` changed."),
    });
  }

  compare_where_bounds(target_id, &old_fn.where_bounds, &new_fn.where_bounds, changes);

  // Compare function-level `:features` (effect contract).
  compare_top_level_features(target_id, &old_fn.features, &new_fn.features, changes);

  // Compare fixed arity and rest parameter.
  if old_fn.arg_types.len() != new_fn.arg_types.len() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "schema-arity-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(format!("{} arg(s)", old_fn.arg_types.len())),
      after: Some(format!("{} arg(s)", new_fn.arg_types.len())),
      reason: format!(
        "Fixed parameter count of `{target_id}` changed from {} to {}.",
        old_fn.arg_types.len(),
        new_fn.arg_types.len()
      ),
    });
  } else {
    for (idx, (old_arg, new_arg)) in old_fn.arg_types.iter().zip(&new_fn.arg_types).enumerate() {
      compare_param_slot(target_id, &format!("args.{idx}"), old_arg, new_arg, changes);
    }
  }

  match (&old_fn.rest_type, &new_fn.rest_type) {
    (Some(old_rest), None) => {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Breaking,
        kind: "schema-rest-removed".to_owned(),
        target: target_id.to_owned(),
        before: Some(format_type_ann(old_rest)),
        after: None,
        reason: format!("Variadic rest parameter was removed from `{target_id}`."),
      });
    }
    (None, Some(new_rest)) => {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Additive,
        kind: "schema-rest-added".to_owned(),
        target: target_id.to_owned(),
        before: None,
        after: Some(format_type_ann(new_rest)),
        reason: format!("Variadic rest parameter was added to `{target_id}`."),
      });
    }
    (Some(old_rest), Some(new_rest)) => {
      compare_param_slot(target_id, "rest", old_rest, new_rest, changes);
    }
    (None, None) => {}
  }

  compare_return_slot(target_id, &old_fn.return_type, &new_fn.return_type, changes);
}

fn compare_where_bounds(
  target_id: &str,
  old_bounds: &[calcit_core::calcit::CalcitGenericBound],
  new_bounds: &[calcit_core::calcit::CalcitGenericBound],
  changes: &mut Vec<ApiChange>,
) {
  if old_bounds == new_bounds {
    return;
  }
  let old_set: BTreeSet<String> = old_bounds.iter().map(|b| format!("{b:?}")).collect();
  let new_set: BTreeSet<String> = new_bounds.iter().map(|b| format!("{b:?}")).collect();
  let added: Vec<_> = new_set.difference(&old_set).collect();
  let removed: Vec<_> = old_set.difference(&new_set).collect();
  if !added.is_empty() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "schema-bounds-tightened".to_owned(),
      target: target_id.to_owned(),
      before: Some(format!("{} bound(s)", old_bounds.len())),
      after: Some(format!("{} bound(s)", new_bounds.len())),
      reason: format!("Generic trait bounds on `{target_id}` were tightened."),
    });
  } else if !removed.is_empty() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Additive,
      kind: "schema-bounds-relaxed".to_owned(),
      target: target_id.to_owned(),
      before: Some(format!("{} bound(s)", old_bounds.len())),
      after: Some(format!("{} bound(s)", new_bounds.len())),
      reason: format!("Generic trait bounds on `{target_id}` were relaxed."),
    });
  }
}

fn compare_top_level_features(
  target_id: &str,
  old_features: &std::collections::HashSet<EdnTag>,
  new_features: &std::collections::HashSet<EdnTag>,
  changes: &mut Vec<ApiChange>,
) {
  if old_features == new_features {
    return;
  }
  let old_set: BTreeSet<&str> = old_features.iter().map(|t| t.ref_str()).collect();
  let new_set: BTreeSet<&str> = new_features.iter().map(|t| t.ref_str()).collect();
  let added: Vec<&str> = new_set.difference(&old_set).copied().collect();
  let removed: Vec<&str> = old_set.difference(&new_set).copied().collect();

  if !added.is_empty() && removed.is_empty() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "schema-features-added".to_owned(),
      target: target_id.to_owned(),
      before: Some(format_feature_set(&old_set)),
      after: Some(format_feature_set(&new_set)),
      reason: format!(
        "Added required `:features` {} on public function `{target_id}`, which can break callers in pure or restricted effect contexts.",
        format_feature_slice(&added)
      ),
    });
  } else if added.is_empty() && !removed.is_empty() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Additive,
      kind: "schema-features-removed".to_owned(),
      target: target_id.to_owned(),
      before: Some(format_feature_set(&old_set)),
      after: Some(format_feature_set(&new_set)),
      reason: format!(
        "Removed `:features` {} from public function `{target_id}` (function is now more pure).",
        format_feature_slice(&removed)
      ),
    });
  } else {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "schema-features-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(format_feature_set(&old_set)),
      after: Some(format_feature_set(&new_set)),
      reason: format!("Changed `:features` on public function `{target_id}`."),
    });
  }
}

/// Compare a parameter slot contravariantly (`old <: new` is compatible/additive; narrowing is breaking).
fn compare_param_slot(
  target_id: &str,
  slot: &str,
  old_arg: &CalcitTypeAnnotation,
  new_arg: &CalcitTypeAnnotation,
  changes: &mut Vec<ApiChange>,
) {
  if old_arg == new_arg {
    return;
  }

  // Handle higher-order callback parameters structurally so `:features` and
  // callback argument/return variance are reported precisely.
  if let (CalcitTypeAnnotation::Fn(old_cb), CalcitTypeAnnotation::Fn(new_cb)) = (old_arg, new_arg) {
    compare_callback_param(target_id, slot, old_cb, new_cb, changes);
    return;
  }

  let old_str = format_type_ann(old_arg);
  let new_str = format_type_ann(new_arg);
  match (old_arg.is_proven_for(new_arg), new_arg.is_proven_for(old_arg)) {
    (true, true) => {}
    (true, false) => {
      // Parameter widened (accepts strictly more inputs): compatible / additive.
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Additive,
        kind: "schema-param-widened".to_owned(),
        target: format!("{target_id} ({slot})"),
        before: Some(old_str),
        after: Some(new_str),
        reason: format!("Parameter `{slot}` of `{target_id}` widened to accept more input types."),
      });
    }
    (false, true) => {
      // Parameter narrowed: existing callers may fail type checking.
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Breaking,
        kind: "schema-param-narrowed".to_owned(),
        target: format!("{target_id} ({slot})"),
        before: Some(old_str),
        after: Some(new_str),
        reason: format!("Parameter `{slot}` of `{target_id}` narrowed and rejects previously valid inputs."),
      });
    }
    (false, false) => {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Breaking,
        kind: "schema-param-changed".to_owned(),
        target: format!("{target_id} ({slot})"),
        before: Some(old_str),
        after: Some(new_str),
        reason: format!("Parameter `{slot}` of `{target_id}` changed to an incompatible type."),
      });
    }
  }
}

fn compare_callback_param(
  target_id: &str,
  slot: &str,
  old_cb: &CalcitFnTypeAnnotation,
  new_cb: &CalcitFnTypeAnnotation,
  changes: &mut Vec<ApiChange>,
) {
  let cb_target = format!("{target_id} ({slot})");

  // Any change to callback parameter `:features` is classified as breaking because
  // it alters the effect boundary contract between caller callbacks and callee invocation.
  if old_cb.features != new_cb.features {
    let old_set: BTreeSet<&str> = old_cb.features.iter().map(|t| t.ref_str()).collect();
    let new_set: BTreeSet<&str> = new_cb.features.iter().map(|t| t.ref_str()).collect();
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "schema-callback-features-changed".to_owned(),
      target: cb_target.clone(),
      before: Some(format_feature_set(&old_set)),
      after: Some(format_feature_set(&new_set)),
      reason: format!(
        "Callback parameter `{slot}` of `{target_id}` changed `:features` contract from {} to {}.",
        format_feature_set(&old_set),
        format_feature_set(&new_set)
      ),
    });
  }

  if old_cb.arg_types.len() != new_cb.arg_types.len() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "schema-callback-arity-changed".to_owned(),
      target: cb_target,
      before: Some(format!("{} arg(s)", old_cb.arg_types.len())),
      after: Some(format!("{} arg(s)", new_cb.arg_types.len())),
      reason: format!(
        "Callback parameter `{slot}` of `{target_id}` changed arity from {} to {}.",
        old_cb.arg_types.len(),
        new_cb.arg_types.len()
      ),
    });
  } else {
    // Callback parameters are in covariant (double-contravariant) position:
    // widening what the callee passes to the callback breaks existing callbacks.
    for (idx, (old_arg, new_arg)) in old_cb.arg_types.iter().zip(&new_cb.arg_types).enumerate() {
      if old_arg == new_arg {
        continue;
      }
      let old_str = format_type_ann(old_arg);
      let new_str = format_type_ann(new_arg);
      match (old_arg.is_proven_for(new_arg), new_arg.is_proven_for(old_arg)) {
        (true, true) => {}
        (false, true) => {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Additive,
            kind: "schema-callback-param-narrowed".to_owned(),
            target: format!("{target_id} ({slot}.args.{idx})"),
            before: Some(old_str),
            after: Some(new_str),
            reason: format!("Callback argument `{idx}` in `{slot}` of `{target_id}` narrowed (existing callbacks still accept it)."),
          });
        }
        (true, false) => {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "schema-callback-param-widened".to_owned(),
            target: format!("{target_id} ({slot}.args.{idx})"),
            before: Some(old_str),
            after: Some(new_str),
            reason: format!("Callback argument `{idx}` in `{slot}` of `{target_id}` widened (existing callbacks may not handle it)."),
          });
        }
        (false, false) => {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "schema-callback-param-changed".to_owned(),
            target: format!("{target_id} ({slot}.args.{idx})"),
            before: Some(old_str),
            after: Some(new_str),
            reason: format!("Callback argument `{idx}` in `{slot}` of `{target_id}` changed incompatibly."),
          });
        }
      }
    }
  }

  // Callback return type is contravariant:
  // narrowing the required return breaks existing callbacks; widening is additive.
  if old_cb.return_type != new_cb.return_type {
    let old_str = format_type_ann(&old_cb.return_type);
    let new_str = format_type_ann(&new_cb.return_type);
    match (
      old_cb.return_type.is_proven_for(&new_cb.return_type),
      new_cb.return_type.is_proven_for(&old_cb.return_type),
    ) {
      (true, true) => {}
      (true, false) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Additive,
          kind: "schema-callback-return-widened".to_owned(),
          target: format!("{target_id} ({slot}.return)"),
          before: Some(old_str),
          after: Some(new_str),
          reason: format!("Callback return type in `{slot}` of `{target_id}` widened (existing callbacks remain valid)."),
        });
      }
      (false, true) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "schema-callback-return-narrowed".to_owned(),
          target: format!("{target_id} ({slot}.return)"),
          before: Some(old_str),
          after: Some(new_str),
          reason: format!("Callback return type in `{slot}` of `{target_id}` narrowed (existing callbacks may fail)."),
        });
      }
      (false, false) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "schema-callback-return-changed".to_owned(),
          target: format!("{target_id} ({slot}.return)"),
          before: Some(old_str),
          after: Some(new_str),
          reason: format!("Callback return type in `{slot}` of `{target_id}` changed incompatibly."),
        });
      }
    }
  }
}

/// Compare a return slot covariantly (`new <: old` is compatible/additive; widening is breaking).
fn compare_return_slot(target_id: &str, old_ret: &CalcitTypeAnnotation, new_ret: &CalcitTypeAnnotation, changes: &mut Vec<ApiChange>) {
  if old_ret == new_ret {
    return;
  }

  // If both return types are `Fn`, compare returned function contract too.
  if let (CalcitTypeAnnotation::Fn(old_fn), CalcitTypeAnnotation::Fn(new_fn)) = (old_ret, new_ret) {
    compare_fn_schema(&format!("{target_id} (return)"), old_fn, new_fn, changes);
    return;
  }

  let old_str = format_type_ann(old_ret);
  let new_str = format_type_ann(new_ret);
  match (old_ret.is_proven_for(new_ret), new_ret.is_proven_for(old_ret)) {
    (true, true) => {}
    (false, true) => {
      // Return narrowed: callers expecting `old_ret` still accept `new_ret`.
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Additive,
        kind: "schema-return-narrowed".to_owned(),
        target: format!("{target_id} (return)"),
        before: Some(old_str),
        after: Some(new_str),
        reason: format!("Return type of `{target_id}` narrowed to a more specific type."),
      });
    }
    (true, false) => {
      // Return widened: callers expecting `old_ret` may break.
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Breaking,
        kind: "schema-return-widened".to_owned(),
        target: format!("{target_id} (return)"),
        reason: format!("Return type of `{target_id}` widened and may break callers expecting `{old_str}`."),
        before: Some(old_str),
        after: Some(new_str),
      });
    }
    (false, false) => {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Breaking,
        kind: "schema-return-changed".to_owned(),
        target: format!("{target_id} (return)"),
        before: Some(old_str),
        after: Some(new_str),
        reason: format!("Return type of `{target_id}` changed incompatibly."),
      });
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawFnParams {
  fixed: usize,
  optional: usize,
  variadic: bool,
}

fn extract_fn_params(code: &Cirru) -> Option<RawFnParams> {
  let Cirru::List(items) = code else { return None };
  let head = items.first().and_then(cirru_leaf_str)?;
  if !matches!(head, "defn" | "defmacro" | "defcomp") {
    return None;
  }
  let Cirru::List(params) = items.get(2)? else { return None };
  let mut fixed = 0usize;
  let mut optional = 0usize;
  let mut variadic = false;
  let mut in_optional = false;
  for param in params {
    match cirru_leaf_str(param) {
      Some("&") => {
        variadic = true;
        break;
      }
      Some("?") => {
        in_optional = true;
      }
      _ => {
        if in_optional {
          optional += 1;
        } else {
          fixed += 1;
        }
      }
    }
  }
  Some(RawFnParams { fixed, optional, variadic })
}

fn compare_raw_param_arity(target_id: &str, old_p: &RawFnParams, new_p: &RawFnParams, changes: &mut Vec<ApiChange>) {
  if old_p == new_p {
    return;
  }
  let describe = |p: &RawFnParams| -> String {
    let mut s = format!("{} required", p.fixed);
    if p.optional > 0 {
      s.push_str(&format!(", {} optional", p.optional));
    }
    if p.variadic {
      s.push_str(", variadic");
    }
    s
  };
  let old_min = old_p.fixed;
  let new_min = new_p.fixed;
  let old_max = if old_p.variadic { None } else { Some(old_p.fixed + old_p.optional) };
  let new_max = if new_p.variadic { None } else { Some(new_p.fixed + new_p.optional) };

  let covers_old = new_min <= old_min
    && match (old_max, new_max) {
      (_, None) => true,
      (None, Some(_)) => false,
      (Some(om), Some(nm)) => nm >= om,
    };

  if covers_old {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Additive,
      kind: "arity-extended".to_owned(),
      target: target_id.to_owned(),
      before: Some(describe(old_p)),
      after: Some(describe(new_p)),
      reason: format!("Parameter arity of `{target_id}` was extended compatibly."),
    });
  } else {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "arity-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(describe(old_p)),
      after: Some(describe(new_p)),
      reason: format!("Parameter arity of `{target_id}` changed incompatibly."),
    });
  }
}

// ---------------------------------------------------------------------------
// Nominal Declaration Parsers & Comparators (`defstruct`, `defenum`, `deftrait`, `defunion`, `deftype`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedStructField {
  type_repr: String,
  has_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedStruct {
  generics: Vec<String>,
  fields: BTreeMap<String, ParsedStructField>,
  impls: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedEnum {
  generics: Vec<String>,
  variants: BTreeMap<String, Vec<String>>,
  impls: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedTrait {
  requires: BTreeSet<String>,
  associated_types: BTreeMap<String, Vec<String>>,
  members: BTreeMap<String, String>,
}

fn parse_struct_decl(code: &Cirru) -> Option<ParsedStruct> {
  let Cirru::List(items) = code else { return None };
  if cirru_leaf_str(items.first()?) != Some("defstruct") {
    return None;
  }
  let (generics, start_idx) = parse_nominal_generics(items);
  let mut fields = BTreeMap::new();
  let mut impls = BTreeSet::new();

  for entry in collect_nominal_member_lists(&items[start_idx..]) {
    let offset = usize::from(matches!(entry.first().and_then(cirru_leaf_str), Some("[]")));
    if offset == 0 && matches!(entry.first().and_then(cirru_leaf_str), Some(":impls")) {
      for trait_node in entry.iter().skip(1) {
        impls.insert(canonical_cirru_repr(trait_node));
      }
      continue;
    }
    let Some(name_node) = entry.get(offset) else { continue };
    let Some(field_name) = cirru_leaf_str(name_node).map(|s| s.trim_start_matches(':').to_owned()) else {
      continue;
    };
    let Some(type_node) = entry.get(offset + 1) else { continue };
    let has_default = entry.len() > offset + 2;
    fields.insert(
      field_name,
      ParsedStructField {
        type_repr: canonical_type_cirru(type_node),
        has_default,
      },
    );
  }

  Some(ParsedStruct { generics, fields, impls })
}

fn compare_defstruct(target_id: &str, old_code: &Cirru, new_code: &Cirru, changes: &mut Vec<ApiChange>) {
  let (Some(old_s), Some(new_s)) = (parse_struct_decl(old_code), parse_struct_decl(new_code)) else {
    if old_code != new_code {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Breaking,
        kind: "struct-changed".to_owned(),
        target: target_id.to_owned(),
        before: Some(canonical_cirru_repr(old_code)),
        after: Some(canonical_cirru_repr(new_code)),
        reason: format!("Public struct `{target_id}` declaration changed."),
      });
    }
    return;
  };

  if old_s.generics.len() != new_s.generics.len() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "struct-generics-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(format!("({})", old_s.generics.join(" "))),
      after: Some(format!("({})", new_s.generics.join(" "))),
      reason: format!("Generic parameter count of struct `{target_id}` changed."),
    });
  }

  let mut all_fields = BTreeSet::new();
  all_fields.extend(old_s.fields.keys().cloned());
  all_fields.extend(new_s.fields.keys().cloned());

  for field in all_fields {
    let field_target = format!("{target_id}/:{field}");
    match (old_s.fields.get(&field), new_s.fields.get(&field)) {
      (Some(old_f), None) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "struct-field-removed".to_owned(),
          target: field_target,
          before: Some(old_f.type_repr.clone()),
          after: None,
          reason: format!("Field `:{field}` was removed from public struct `{target_id}`."),
        });
      }
      (None, Some(new_f)) => {
        if new_f.has_default {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Additive,
            kind: "struct-field-added-with-default".to_owned(),
            target: field_target,
            before: None,
            after: Some(new_f.type_repr.clone()),
            reason: format!(
              "Field `:{field}` with a default value was added to public struct `{target_id}` (existing constructors remain valid)."
            ),
          });
        } else {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "struct-field-added".to_owned(),
            target: field_target,
            before: None,
            after: Some(new_f.type_repr.clone()),
            reason: format!(
              "Required field `:{field}` (without default) was added to public struct `{target_id}`, breaking existing constructors."
            ),
          });
        }
      }
      (Some(old_f), Some(new_f)) => {
        if old_f.type_repr != new_f.type_repr {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "struct-field-type-changed".to_owned(),
            target: field_target.clone(),
            before: Some(old_f.type_repr.clone()),
            after: Some(new_f.type_repr.clone()),
            reason: format!("Field `:{field}` on public struct `{target_id}` changed type."),
          });
        }
        if old_f.has_default && !new_f.has_default {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "struct-field-default-removed".to_owned(),
            target: field_target,
            before: Some("has default".to_owned()),
            after: Some("required".to_owned()),
            reason: format!("Default value for field `:{field}` on public struct `{target_id}` was removed."),
          });
        } else if !old_f.has_default && new_f.has_default {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Additive,
            kind: "struct-field-default-added".to_owned(),
            target: field_target,
            before: Some("required".to_owned()),
            after: Some("has default".to_owned()),
            reason: format!("Default value was added for field `:{field}` on public struct `{target_id}`."),
          });
        }
      }
      (None, None) => {}
    }
  }

  for removed_impl in old_s.impls.difference(&new_s.impls) {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "struct-impl-removed".to_owned(),
      target: target_id.to_owned(),
      before: Some(removed_impl.clone()),
      after: None,
      reason: format!("Trait `{removed_impl}` was removed from `:impls` of public struct `{target_id}`."),
    });
  }
  for added_impl in new_s.impls.difference(&old_s.impls) {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Additive,
      kind: "struct-impl-added".to_owned(),
      target: target_id.to_owned(),
      before: None,
      after: Some(added_impl.clone()),
      reason: format!("Trait `{added_impl}` was added to `:impls` of public struct `{target_id}`."),
    });
  }
}

fn parse_enum_decl(code: &Cirru) -> Option<ParsedEnum> {
  let Cirru::List(items) = code else { return None };
  if cirru_leaf_str(items.first()?) != Some("defenum") {
    return None;
  }
  let (generics, start_idx) = parse_nominal_generics(items);
  let mut variants = BTreeMap::new();
  let mut impls = BTreeSet::new();

  for entry in collect_nominal_member_lists(&items[start_idx..]) {
    let offset = usize::from(matches!(entry.first().and_then(cirru_leaf_str), Some("[]")));
    if offset == 0 && matches!(entry.first().and_then(cirru_leaf_str), Some(":impls")) {
      for trait_node in entry.iter().skip(1) {
        impls.insert(canonical_cirru_repr(trait_node));
      }
      continue;
    }
    let Some(name_node) = entry.get(offset) else { continue };
    let Some(variant_name) = cirru_leaf_str(name_node).map(|s| s.trim_start_matches(':').to_owned()) else {
      continue;
    };
    let payloads = entry.iter().skip(offset + 1).map(canonical_type_cirru).collect();
    variants.insert(variant_name, payloads);
  }

  Some(ParsedEnum { generics, variants, impls })
}

fn compare_defenum(target_id: &str, old_code: &Cirru, new_code: &Cirru, changes: &mut Vec<ApiChange>) {
  let (Some(old_e), Some(new_e)) = (parse_enum_decl(old_code), parse_enum_decl(new_code)) else {
    if old_code != new_code {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Breaking,
        kind: "enum-changed".to_owned(),
        target: target_id.to_owned(),
        before: Some(canonical_cirru_repr(old_code)),
        after: Some(canonical_cirru_repr(new_code)),
        reason: format!("Public enum `{target_id}` declaration changed."),
      });
    }
    return;
  };

  if old_e.generics.len() != new_e.generics.len() {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "enum-generics-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(format!("({})", old_e.generics.join(" "))),
      after: Some(format!("({})", new_e.generics.join(" "))),
      reason: format!("Generic parameter count of enum `{target_id}` changed."),
    });
  }

  let mut all_variants = BTreeSet::new();
  all_variants.extend(old_e.variants.keys().cloned());
  all_variants.extend(new_e.variants.keys().cloned());

  for variant in all_variants {
    let var_target = format!("{target_id}/:{variant}");
    match (old_e.variants.get(&variant), new_e.variants.get(&variant)) {
      (Some(old_payloads), None) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "enum-variant-removed".to_owned(),
          target: var_target,
          before: Some(format_variant_payloads(old_payloads)),
          after: None,
          reason: format!("Variant `:{variant}` was removed from public enum `{target_id}`."),
        });
      }
      (None, Some(new_payloads)) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "enum-variant-added".to_owned(),
          target: var_target,
          before: None,
          after: Some(format_variant_payloads(new_payloads)),
          reason: format!(
            "Variant `:{variant}` was added to existing public enum `{target_id}`, which can break exhaustive `match` expressions in downstream callers."
          ),
        });
      }
      (Some(old_payloads), Some(new_payloads)) => {
        if old_payloads != new_payloads {
          changes.push(ApiChange {
            severity: ApiChangeSeverity::Breaking,
            kind: "enum-variant-payload-changed".to_owned(),
            target: var_target,
            before: Some(format_variant_payloads(old_payloads)),
            after: Some(format_variant_payloads(new_payloads)),
            reason: format!("Payload types of variant `:{variant}` on public enum `{target_id}` changed."),
          });
        }
      }
      (None, None) => {}
    }
  }

  for removed_impl in old_e.impls.difference(&new_e.impls) {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "enum-impl-removed".to_owned(),
      target: target_id.to_owned(),
      before: Some(removed_impl.clone()),
      after: None,
      reason: format!("Trait `{removed_impl}` was removed from `:impls` of public enum `{target_id}`."),
    });
  }
  for added_impl in new_e.impls.difference(&old_e.impls) {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Additive,
      kind: "enum-impl-added".to_owned(),
      target: target_id.to_owned(),
      before: None,
      after: Some(added_impl.clone()),
      reason: format!("Trait `{added_impl}` was added to `:impls` of public enum `{target_id}`."),
    });
  }
}

fn parse_trait_decl(code: &Cirru) -> Option<ParsedTrait> {
  let Cirru::List(items) = code else { return None };
  let head = cirru_leaf_str(items.first()?)?;
  if !matches!(head, "deftrait" | "defexternal") {
    return None;
  }
  let mut requires = BTreeSet::new();
  let mut associated_types = BTreeMap::new();
  let mut members = BTreeMap::new();

  for entry in collect_nominal_member_lists(&items[2.min(items.len())..]) {
    let Some(first) = entry.first() else { continue };
    match cirru_leaf_str(first) {
      Some("requires") => {
        for parent in entry.iter().skip(1) {
          requires.insert(canonical_cirru_repr(parent));
        }
      }
      Some(":types") => {
        for assoc in entry.iter().skip(1) {
          match assoc {
            Cirru::Leaf(name) => {
              associated_types.insert(name.trim_start_matches([':', '\'']).to_owned(), vec![]);
            }
            Cirru::List(parts) => {
              let offset = usize::from(matches!(parts.first().and_then(cirru_leaf_str), Some("[]")));
              if let Some(name) = parts.get(offset).and_then(cirru_leaf_str) {
                let params = parts.iter().skip(offset + 1).map(canonical_cirru_repr).collect::<Vec<_>>();
                associated_types.insert(name.trim_start_matches([':', '\'']).to_owned(), params);
              }
            }
          }
        }
      }
      Some("[]") => {
        // Legacy `([] .method type)` form.
        if let (Some(name_node), Some(sig_node)) = (entry.get(1), entry.get(2))
          && let Some(name) = cirru_leaf_str(name_node)
        {
          members.insert(name.to_owned(), canonical_type_cirru(sig_node));
        }
      }
      Some(name) if name.starts_with('.') || name.starts_with(':') => {
        if let Some(sig_node) = entry.get(1) {
          members.insert(name.to_owned(), canonical_type_cirru(sig_node));
        }
      }
      _ => {
        // Check legacy `('requires Parent)` form.
        if let Cirru::List(q) = first
          && q.len() == 2
          && cirru_leaf_str(&q[0]) == Some("quote")
          && cirru_leaf_str(&q[1]) == Some("requires")
        {
          for parent in entry.iter().skip(1) {
            requires.insert(canonical_cirru_repr(parent));
          }
        }
      }
    }
  }

  Some(ParsedTrait {
    requires,
    associated_types,
    members,
  })
}

fn compare_deftrait(target_id: &str, old_code: &Cirru, new_code: &Cirru, changes: &mut Vec<ApiChange>) {
  let (Some(old_t), Some(new_t)) = (parse_trait_decl(old_code), parse_trait_decl(new_code)) else {
    if old_code != new_code {
      changes.push(ApiChange {
        severity: ApiChangeSeverity::Breaking,
        kind: "trait-changed".to_owned(),
        target: target_id.to_owned(),
        before: Some(canonical_cirru_repr(old_code)),
        after: Some(canonical_cirru_repr(new_code)),
        reason: format!("Public trait `{target_id}` declaration changed."),
      });
    }
    return;
  };

  for removed_req in old_t.requires.difference(&new_t.requires) {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "trait-requirement-removed".to_owned(),
      target: target_id.to_owned(),
      before: Some(removed_req.clone()),
      after: None,
      reason: format!("Supertrait requirement `{removed_req}` was removed from public trait `{target_id}`."),
    });
  }
  for added_req in new_t.requires.difference(&old_t.requires) {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "trait-requirement-added".to_owned(),
      target: target_id.to_owned(),
      before: None,
      after: Some(added_req.clone()),
      reason: format!("Supertrait requirement `{added_req}` was added to public trait `{target_id}`."),
    });
  }

  let mut all_assoc = BTreeSet::new();
  all_assoc.extend(old_t.associated_types.keys().cloned());
  all_assoc.extend(new_t.associated_types.keys().cloned());
  for assoc in all_assoc {
    let assoc_target = format!("{target_id}::{assoc}");
    match (old_t.associated_types.get(&assoc), new_t.associated_types.get(&assoc)) {
      (Some(old_p), None) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "trait-associated-type-removed".to_owned(),
          target: assoc_target,
          before: Some(format!(":{assoc} {}", old_p.join(" ")).trim().to_owned()),
          after: None,
          reason: format!("Associated type `{assoc}` was removed from public trait `{target_id}`."),
        });
      }
      (None, Some(new_p)) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "trait-associated-type-added".to_owned(),
          target: assoc_target,
          before: None,
          after: Some(format!(":{assoc} {}", new_p.join(" ")).trim().to_owned()),
          reason: format!("Associated type `{assoc}` was added to public trait `{target_id}`."),
        });
      }
      (Some(old_p), Some(new_p)) if old_p != new_p => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "trait-associated-type-changed".to_owned(),
          target: assoc_target,
          before: Some(old_p.join(" ")),
          after: Some(new_p.join(" ")),
          reason: format!("Associated type `{assoc}` parameters changed on public trait `{target_id}`."),
        });
      }
      _ => {}
    }
  }

  let mut all_members = BTreeSet::new();
  all_members.extend(old_t.members.keys().cloned());
  all_members.extend(new_t.members.keys().cloned());
  for member in all_members {
    let member_target = format!("{target_id}/{member}");
    match (old_t.members.get(&member), new_t.members.get(&member)) {
      (Some(old_sig), None) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "trait-method-removed".to_owned(),
          target: member_target,
          before: Some(old_sig.clone()),
          after: None,
          reason: format!("Member `{member}` was removed from public trait `{target_id}`."),
        });
      }
      (None, Some(new_sig)) => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "trait-method-added".to_owned(),
          target: member_target,
          before: None,
          after: Some(new_sig.clone()),
          reason: format!("Required member `{member}` was added to public trait `{target_id}`, breaking existing implementors."),
        });
      }
      (Some(old_sig), Some(new_sig)) if old_sig != new_sig => {
        changes.push(ApiChange {
          severity: ApiChangeSeverity::Breaking,
          kind: "trait-method-signature-changed".to_owned(),
          target: member_target,
          before: Some(old_sig.clone()),
          after: Some(new_sig.clone()),
          reason: format!("Signature of member `{member}` on public trait `{target_id}` changed."),
        });
      }
      _ => {}
    }
  }
}

fn compare_defunion(target_id: &str, old_code: &Cirru, new_code: &Cirru, changes: &mut Vec<ApiChange>) {
  let members = |code: &Cirru| -> BTreeSet<String> {
    let Cirru::List(items) = code else {
      return BTreeSet::new();
    };
    items.iter().skip(2).map(canonical_type_cirru).collect()
  };
  let old_m = members(old_code);
  let new_m = members(new_code);
  for removed in old_m.difference(&new_m) {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "union-member-removed".to_owned(),
      target: target_id.to_owned(),
      before: Some(removed.clone()),
      after: None,
      reason: format!("Member `{removed}` was removed from public union `{target_id}`."),
    });
  }
  for added in new_m.difference(&old_m) {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "union-member-added".to_owned(),
      target: target_id.to_owned(),
      before: None,
      after: Some(added.clone()),
      reason: format!("Member `{added}` was added to public union `{target_id}`."),
    });
  }
}

fn compare_deftype(target_id: &str, old_code: &Cirru, new_code: &Cirru, changes: &mut Vec<ApiChange>) {
  let target_repr = |code: &Cirru| -> String {
    let Cirru::List(items) = code else {
      return canonical_cirru_repr(code);
    };
    items.iter().skip(2).map(canonical_type_cirru).collect::<Vec<_>>().join(" ")
  };
  let old_r = target_repr(old_code);
  let new_r = target_repr(new_code);
  if old_r != new_r {
    changes.push(ApiChange {
      severity: ApiChangeSeverity::Breaking,
      kind: "type-alias-changed".to_owned(),
      target: target_id.to_owned(),
      before: Some(old_r),
      after: Some(new_r),
      reason: format!("Public type alias `{target_id}` target changed."),
    });
  }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn code_head(code: &Cirru) -> Option<&str> {
  let Cirru::List(items) = code else { return None };
  items.first().and_then(cirru_leaf_str)
}

fn cirru_leaf_str(node: &Cirru) -> Option<&str> {
  match node {
    Cirru::Leaf(s) => Some(s.as_ref()),
    Cirru::List(_) => None,
  }
}

fn extract_defimpl_identity(code: &Cirru) -> Option<(String, String)> {
  let Cirru::List(items) = code else { return None };
  if cirru_leaf_str(items.first()?) != Some("defimpl") {
    return None;
  }
  let receiver = canonical_cirru_repr(items.get(1)?);
  let trait_name = canonical_cirru_repr(items.get(2)?);
  Some((receiver, trait_name))
}

/// Extract generic parameter list from `defstruct Name ('T 'U) ...` or `defenum Name ('T) ...`.
fn parse_nominal_generics(items: &[Cirru]) -> (Vec<String>, usize) {
  let mut idx = 2.min(items.len());
  let mut generics = Vec::new();
  if let Some(Cirru::List(candidate)) = items.get(idx) {
    let is_generics_list = !candidate.is_empty()
      && candidate.iter().all(|node| {
        cirru_leaf_str(node).is_some_and(|s| s.starts_with('\'') || s.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
      })
      && !matches!(candidate.first().and_then(cirru_leaf_str), Some(s) if s.starts_with(':') || s == "[]" || s == "{}");
    if is_generics_list {
      for node in candidate {
        if let Some(s) = cirru_leaf_str(node) {
          generics.push(s.trim_start_matches('\'').to_owned());
        }
      }
      idx += 1;
    }
  }
  // Skip optional `(:where ...)` clause if present.
  if let Some(Cirru::List(clause)) = items.get(idx)
    && matches!(clause.first().and_then(cirru_leaf_str), Some(":where" | "where"))
  {
    idx += 1;
  }
  (generics, idx)
}

/// Flatten member lists of `defstruct`/`defenum`/`deftrait`, handling both direct items and `{}` wrappers.
fn collect_nominal_member_lists(slice: &[Cirru]) -> Vec<&[Cirru]> {
  let mut out = Vec::new();
  for item in slice {
    let Cirru::List(list) = item else { continue };
    if matches!(list.first().and_then(cirru_leaf_str), Some("{}")) {
      for inner in list.iter().skip(1) {
        if let Cirru::List(inner_list) = inner {
          out.push(inner_list.as_slice());
        }
      }
    } else {
      out.push(list.as_slice());
    }
  }
  out
}

/// Strip outer `(quote ...)` wrapper when comparing type expressions in nominal declarations.
fn canonical_type_cirru(node: &Cirru) -> String {
  if let Cirru::List(items) = node
    && items.len() == 2
    && cirru_leaf_str(&items[0]) == Some("quote")
  {
    return canonical_cirru_repr(&items[1]);
  }
  canonical_cirru_repr(node)
}

fn canonical_cirru_repr(node: &Cirru) -> String {
  match node {
    Cirru::Leaf(s) => s.to_string(),
    Cirru::List(items) => {
      let inner = items.iter().map(canonical_cirru_repr).collect::<Vec<_>>().join(" ");
      format!("({inner})")
    }
  }
}

fn format_type_ann(ann: &CalcitTypeAnnotation) -> String {
  ann.to_brief_string()
}

fn format_generics(generics: &[Arc<str>]) -> String {
  if generics.is_empty() {
    "none".to_owned()
  } else {
    format!("({})", generics.iter().map(|g| g.as_ref()).collect::<Vec<_>>().join(" "))
  }
}

fn format_feature_set(features: &BTreeSet<&str>) -> String {
  if features.is_empty() {
    "#{}".to_owned()
  } else {
    let joined = features.iter().map(|f| format!(":{f}")).collect::<Vec<_>>().join(" ");
    format!("#{{{joined}}}")
  }
}

fn format_feature_slice(features: &[&str]) -> String {
  let joined = features.iter().map(|f| format!(":{f}")).collect::<Vec<_>>().join(" ");
  format!("#{{{joined}}}")
}

fn format_variant_payloads(payloads: &[String]) -> String {
  if payloads.is_empty() {
    "unit".to_owned()
  } else {
    payloads.join(" ")
  }
}

fn summarize_definition_contract(entry: &CodeEntry) -> String {
  if !snapshot::schema_annotation_is_missing(&entry.schema) {
    return format_type_ann(&entry.schema);
  }
  classify_def_kind(entry).as_str().to_owned()
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::calcit::{CalcitFnTypeAnnotation, CalcitTypeAnnotation, SchemaKind};
  use calcit_core::snapshot::{FileInSnapShot, NsEntry, Snapshot};
  use std::collections::{HashMap, HashSet};

  fn parse_code(src: &str) -> Cirru {
    cirru_parser::parse(src).expect("valid cirru").into_iter().next().expect("one expr")
  }

  fn make_entry(code: &str, schema: Arc<CalcitTypeAnnotation>) -> CodeEntry {
    CodeEntry {
      doc: String::new(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: parse_code(code),
      schema,
      ffi: None,
    }
  }

  fn fn_schema(args: Vec<Arc<CalcitTypeAnnotation>>, ret: Arc<CalcitTypeAnnotation>, features: &[&str]) -> Arc<CalcitTypeAnnotation> {
    let mut feat_set = HashSet::new();
    for f in features {
      feat_set.insert(EdnTag::new(*f));
    }
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: args,
      return_type: ret,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(feat_set),
      runtime_arity: None,
      open_reason: Default::default(),
      guard: None,
      cases: Arc::new(vec![]),
    })))
  }

  fn make_snapshot(pkg: &str, files: Vec<(&str, Vec<(&str, CodeEntry)>)>) -> Snapshot {
    let mut snap = Snapshot {
      package: pkg.to_owned(),
      ..Default::default()
    };
    for (ns, defs) in files {
      let mut def_map = HashMap::new();
      for (name, entry) in defs {
        def_map.insert(name.to_owned(), entry);
      }
      snap.files.insert(
        ns.to_owned(),
        FileInSnapShot {
          ns: NsEntry {
            doc: String::new(),
            code: parse_code(&format!("ns {ns}")),
          },
          defs: def_map,
        },
      );
    }
    snap
  }

  #[test]
  fn identical_snapshots_report_none() {
    let schema = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::Number),
      &[],
    );
    let snap = make_snapshot(
      "demo",
      vec![("demo.core", vec![("inc", make_entry("defn inc (x) (+ x 1)", schema))])],
    );
    let report = compare_snapshots(&snap, &snap, "old.cirru", "new.cirru");
    assert_eq!(report.compatibility, CompatibilityLevel::None);
    assert_eq!(report.recommended_bump, "none");
    assert_eq!(report.pre_1_0_bump, "none");
    assert!(report.changes.is_empty());
  }

  #[test]
  fn body_and_doc_only_changes_report_patch() {
    let schema = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::Number),
      &[],
    );
    let base = make_snapshot(
      "demo",
      vec![("demo.core", vec![("inc", make_entry("defn inc (x) (+ x 1)", schema.clone()))])],
    );
    let mut target_entry = make_entry("defn inc (x) (+ 1 x)", schema);
    target_entry.doc = "Increments x".to_owned();
    let target = make_snapshot("demo", vec![("demo.core", vec![("inc", target_entry)])]);

    let report = compare_snapshots(&base, &target, "old.cirru", "new.cirru");
    assert_eq!(report.compatibility, CompatibilityLevel::Patch);
    assert_eq!(report.recommended_bump, "patch");
    assert_eq!(report.pre_1_0_bump, "patch");
    assert_eq!(report.summary.patch, 1);
    assert_eq!(report.changes[0].kind, "body-changed");
  }

  #[test]
  fn added_public_def_reports_additive_and_pre_1_0_patch() {
    let schema = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::Number),
      &[],
    );
    let base = make_snapshot("demo", vec![("demo.core", vec![("a", make_entry("defn a (x) x", schema.clone()))])]);
    let target = make_snapshot(
      "demo",
      vec![(
        "demo.core",
        vec![
          ("a", make_entry("defn a (x) x", schema.clone())),
          ("b", make_entry("defn b (x) x", schema)),
        ],
      )],
    );

    let report = compare_snapshots(&base, &target, "old.cirru", "new.cirru");
    assert_eq!(report.compatibility, CompatibilityLevel::Additive);
    assert_eq!(report.recommended_bump, "minor");
    assert_eq!(report.pre_1_0_bump, "patch");
    assert_eq!(report.changes[0].kind, "definition-added");
  }

  #[test]
  fn removed_public_def_reports_breaking_and_pre_1_0_minor() {
    let schema = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::Number),
      &[],
    );
    let base = make_snapshot("demo", vec![("demo.core", vec![("a", make_entry("defn a (x) x", schema))])]);
    let target = make_snapshot("demo", vec![("demo.core", vec![])]);

    let report = compare_snapshots(&base, &target, "old.cirru", "new.cirru");
    assert_eq!(report.compatibility, CompatibilityLevel::Breaking);
    assert_eq!(report.recommended_bump, "major");
    assert_eq!(report.pre_1_0_bump, "minor");
    assert_eq!(report.changes[0].kind, "definition-removed");
  }

  #[test]
  fn adding_function_features_is_breaking_removing_is_additive() {
    let pure = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::String)],
      Arc::new(CalcitTypeAnnotation::Unit),
      &[],
    );
    let io = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::String)],
      Arc::new(CalcitTypeAnnotation::Unit),
      &["io"],
    );

    let base = make_snapshot("demo", vec![("demo.core", vec![("log!", make_entry("defn log! (s) nil", pure))])]);
    let target = make_snapshot("demo", vec![("demo.core", vec![("log!", make_entry("defn log! (s) nil", io))])]);

    let added_report = compare_snapshots(&base, &target, "old.cirru", "new.cirru");
    assert_eq!(added_report.compatibility, CompatibilityLevel::Breaking);
    assert_eq!(added_report.changes[0].kind, "schema-features-added");

    let removed_report = compare_snapshots(&target, &base, "old.cirru", "new.cirru");
    assert_eq!(removed_report.compatibility, CompatibilityLevel::Additive);
    assert_eq!(removed_report.changes[0].kind, "schema-features-removed");
  }

  #[test]
  fn changing_callback_parameter_features_is_breaking() {
    let cb_pure = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::String)],
      Arc::new(CalcitTypeAnnotation::Unit),
      &[],
    );
    let cb_state = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::String)],
      Arc::new(CalcitTypeAnnotation::Unit),
      &["state"],
    );
    let old_schema = fn_schema(vec![cb_pure], Arc::new(CalcitTypeAnnotation::Unit), &[]);
    let new_schema = fn_schema(vec![cb_state], Arc::new(CalcitTypeAnnotation::Unit), &[]);

    let base = make_snapshot(
      "alerts",
      vec![("alerts.core", vec![("on-alert", make_entry("defn on-alert (cb) nil", old_schema))])],
    );
    let target = make_snapshot(
      "alerts",
      vec![("alerts.core", vec![("on-alert", make_entry("defn on-alert (cb) nil", new_schema))])],
    );

    let report = compare_snapshots(&base, &target, "old.cirru", "new.cirru");
    assert_eq!(report.compatibility, CompatibilityLevel::Breaking);
    assert_eq!(report.changes[0].kind, "schema-callback-features-changed");
  }

  #[test]
  fn parameter_narrowing_and_return_widening_are_breaking_while_inverse_is_additive() {
    let wide_param = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::Dynamic)],
      Arc::new(CalcitTypeAnnotation::Number),
      &[],
    );
    let narrow_param = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::Number),
      &[],
    );
    let wide_ret = fn_schema(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::Dynamic),
      &[],
    );

    let s_wide_param = make_snapshot("demo", vec![("demo.core", vec![("f", make_entry("defn f (x) x", wide_param))])]);
    let s_narrow = make_snapshot("demo", vec![("demo.core", vec![("f", make_entry("defn f (x) x", narrow_param))])]);
    let s_wide_ret = make_snapshot("demo", vec![("demo.core", vec![("f", make_entry("defn f (x) x", wide_ret))])]);

    // Param narrowed: Dynamic -> Number => breaking
    let r1 = compare_snapshots(&s_wide_param, &s_narrow, "a", "b");
    assert_eq!(r1.compatibility, CompatibilityLevel::Breaking);
    assert_eq!(r1.changes[0].kind, "schema-param-narrowed");

    // Param widened: Number -> Dynamic => additive
    let r2 = compare_snapshots(&s_narrow, &s_wide_param, "a", "b");
    assert_eq!(r2.compatibility, CompatibilityLevel::Additive);
    assert_eq!(r2.changes[0].kind, "schema-param-widened");

    // Return widened: Number -> Dynamic => breaking
    let r3 = compare_snapshots(&s_narrow, &s_wide_ret, "a", "b");
    assert_eq!(r3.compatibility, CompatibilityLevel::Breaking);
    assert_eq!(r3.changes[0].kind, "schema-return-widened");

    // Return narrowed: Dynamic -> Number => additive
    let r4 = compare_snapshots(&s_wide_ret, &s_narrow, "a", "b");
    assert_eq!(r4.compatibility, CompatibilityLevel::Additive);
    assert_eq!(r4.changes[0].kind, "schema-return-narrowed");
  }

  #[test]
  fn struct_enum_trait_changes_are_classified_accurately() {
    let base = make_snapshot(
      "demo",
      vec![(
        "demo.types",
        vec![
          (
            "User",
            make_entry("defstruct User (:name String)", Arc::new(CalcitTypeAnnotation::Dynamic)),
          ),
          (
            "Status",
            make_entry("defenum Status (:ok) (:err String)", Arc::new(CalcitTypeAnnotation::Dynamic)),
          ),
          (
            "Render",
            make_entry(
              "deftrait Render (.render (Fn Self (-> String)))",
              Arc::new(CalcitTypeAnnotation::Dynamic),
            ),
          ),
        ],
      )],
    );
    let target = make_snapshot(
      "demo",
      vec![(
        "demo.types",
        vec![
          (
            "User",
            make_entry(
              "defstruct User (:name String) (:role String |guest)",
              Arc::new(CalcitTypeAnnotation::Dynamic),
            ),
          ),
          (
            "Status",
            make_entry(
              "defenum Status (:ok) (:err String) (:pending)",
              Arc::new(CalcitTypeAnnotation::Dynamic),
            ),
          ),
          (
            "Render",
            make_entry(
              "deftrait Render (.render (Fn Self (-> String))) (.id (Fn Self (-> Number)))",
              Arc::new(CalcitTypeAnnotation::Dynamic),
            ),
          ),
        ],
      )],
    );

    let report = compare_snapshots(&base, &target, "old.cirru", "new.cirru");
    assert_eq!(report.compatibility, CompatibilityLevel::Breaking);
    assert!(
      report
        .changes
        .iter()
        .any(|c| c.kind == "struct-field-added-with-default" && c.severity == ApiChangeSeverity::Additive)
    );
    assert!(
      report
        .changes
        .iter()
        .any(|c| c.kind == "enum-variant-added" && c.severity == ApiChangeSeverity::Breaking)
    );
    assert!(
      report
        .changes
        .iter()
        .any(|c| c.kind == "trait-method-added" && c.severity == ApiChangeSeverity::Breaking)
    );
  }

  #[test]
  fn test_namespaces_are_excluded_and_private_changes_are_patch() {
    let mut priv_old = make_entry("defn helper (x) x", Arc::new(CalcitTypeAnnotation::Dynamic));
    priv_old.tags.insert(EdnTag::new("private"));
    let mut priv_new = make_entry("defn helper (x y) (+ x y)", Arc::new(CalcitTypeAnnotation::Dynamic));
    priv_new.tags.insert(EdnTag::new("private"));

    let base = make_snapshot(
      "demo",
      vec![
        ("demo.core", vec![("helper", priv_old)]),
        (
          "demo.test",
          vec![(
            "run-tests",
            make_entry("defn run-tests () nil", Arc::new(CalcitTypeAnnotation::Dynamic)),
          )],
        ),
      ],
    );
    let target = make_snapshot("demo", vec![("demo.core", vec![("helper", priv_new)])]);

    let report = compare_snapshots(&base, &target, "old.cirru", "new.cirru");
    assert_eq!(report.compatibility, CompatibilityLevel::Patch);
    assert_eq!(report.summary.breaking, 0);
    assert_eq!(report.summary.patch, 1);
    assert_eq!(report.changes[0].kind, "private-definition-changed");
  }
}
