use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use calcit_core::program;
use calcit_core::snapshot::{self, FeaturePolicy, SnapshotTarget};
use serde::Serialize;

pub(super) type DefinitionGraph = BTreeMap<String, BTreeSet<String>>;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(super) struct SchemaContextEntry {
  pub(super) symbol: String,
  pub(super) schema: String,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct CheckDiagnostic {
  pub(super) severity: &'static str,
  pub(super) code: Option<String>,
  pub(super) message: String,
  pub(super) definition: String,
  pub(super) path: Vec<u16>,
  pub(super) hint: Option<String>,
  pub(super) expected: Option<String>,
  pub(super) actual: Option<String>,
  pub(super) provenance: Vec<calcit_core::calcit::CalcitErrProvenance>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) snippet: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) caller: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) callee: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DefinitionResult {
  pub(super) definition: String,
  pub(super) status: &'static str,
  pub(super) blocked_by: Vec<String>,
  pub(super) diagnostics: Vec<CheckDiagnostic>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct CheckSummary {
  pub(super) total: usize,
  pub(super) passed: usize,
  pub(super) failed: usize,
  pub(super) blocked: usize,
  pub(super) cascaded: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(super) struct RootCauseLocation {
  pub(super) definition: String,
  pub(super) path: Vec<u16>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(super) struct RootCauseGroup {
  pub(super) code: Option<String>,
  pub(super) message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) hint: Option<String>,
  pub(super) count: usize,
  pub(super) locations: Vec<RootCauseLocation>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct CheckData {
  pub(super) status: &'static str,
  /// `reachable` (entry closure) or `all-defs` (entry closure plus all project definitions)
  pub(super) scope: &'static str,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub(super) root_cause_only: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub(super) include_schemas: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub(super) include_tests: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) suppressed_downstream: Option<usize>,
  pub(super) entries: Vec<String>,
  pub(super) summary: CheckSummary,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) root_cause_groups: Vec<RootCauseGroup>,
  pub(super) definitions: Vec<DefinitionResult>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) schemas: Vec<SchemaContextEntry>,
  /// Non-failing diagnostics such as `W_OPEN_FAMILY`; they never change `status`.
  pub(super) advisories: Vec<CheckDiagnostic>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(super) struct CompactCheckDiagnostic {
  pub(super) severity: &'static str,
  pub(super) code: Option<String>,
  pub(super) message: String,
  /// Present only when the offending expression belongs to another definition (or an advisory).
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) definition: Option<String>,
  pub(super) path: Vec<u16>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) hint: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) snippet: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) caller: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) callee: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(super) struct CompactDefinitionResult {
  pub(super) definition: String,
  pub(super) status: &'static str,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) blocked_by: Vec<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) diagnostics: Vec<CompactCheckDiagnostic>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct CompactCheckData {
  pub(super) status: &'static str,
  pub(super) scope: &'static str,
  pub(super) summary_only: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub(super) failures_only: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub(super) root_cause_only: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub(super) include_schemas: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub(super) include_tests: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) suppressed_downstream: Option<usize>,
  pub(super) entries: Vec<String>,
  pub(super) summary: CheckSummary,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) root_cause_groups: Vec<RootCauseGroup>,
  pub(super) definitions: Vec<CompactDefinitionResult>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) schemas: Vec<SchemaContextEntry>,
  pub(super) advisories: Vec<CompactCheckDiagnostic>,
}

/// Per-entry runtime/checking context captured from the Snapshot.
#[derive(Debug, Clone)]
pub(super) struct EntryCheckContext {
  pub(super) name: String,
  pub(super) init_fn: String,
  pub(super) reload_fn: String,
  pub(super) init_ns: String,
  pub(super) init_def: String,
  pub(super) reload_ns: String,
  pub(super) reload_def: String,
  pub(super) mode: snapshot::SnapshotRunMode,
  pub(super) target: Option<SnapshotTarget>,
  pub(super) type_slots: HashMap<String, String>,
  pub(super) feature_policy: HashMap<String, FeaturePolicy>,
}

/// Restores global entry target, feature policy, and type slots when leaving
/// multi-entry checking.
pub(super) struct EntryContextGuard {
  target: Option<SnapshotTarget>,
  feature_policy: HashMap<String, FeaturePolicy>,
  type_slots: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
}

impl EntryContextGuard {
  pub(super) fn capture(initial_feature_policy: &HashMap<String, FeaturePolicy>) -> Self {
    Self {
      target: program::active_entry_target(),
      feature_policy: initial_feature_policy.clone(),
      type_slots: calcit_core::calcit::entry_type_slots(),
    }
  }
}

impl Drop for EntryContextGuard {
  fn drop(&mut self) {
    program::configure_entry_target(self.target);
    program::configure_entry_feature_policy(&self.feature_policy);
    calcit_core::calcit::install_entry_type_slots(std::mem::take(&mut self.type_slots));
  }
}
