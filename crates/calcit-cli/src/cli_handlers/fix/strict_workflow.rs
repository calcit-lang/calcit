//! Strict workflow manifest, evidence collection, and verification helpers.

use super::*;

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowManifest {
  pub(super) workflow: &'static str,
  pub(super) mode: &'static str,
  pub(super) status: &'static str,
  pub(super) entries: Vec<StrictWorkflowEntry>,
  pub(super) safe_fixes: StrictWorkflowSafeFixes,
  pub(super) review_required: StrictWorkflowReviewRequired,
  pub(super) retained_type_boundaries: Vec<StrictWorkflowTypeFinding>,
  pub(super) preflight: crate::verification::PreflightReport,
  pub(super) verification: StrictWorkflowVerification,
  pub(super) resume: StrictWorkflowResume,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowEntry {
  pub(super) name: String,
  pub(super) mode: String,
  pub(super) target: String,
  pub(super) init_fn: String,
  pub(super) reload_fn: String,
  pub(super) type_slots: BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowSafeFixes {
  pub(super) preset: &'static str,
  pub(super) suggestions: usize,
  pub(super) status: &'static str,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowReviewRequired {
  pub(super) source_fixes: Vec<StrictWorkflowSourceReview>,
  pub(super) type_findings: Vec<StrictWorkflowTypeFinding>,
  pub(super) ffi_boundaries: Vec<type_coverage::FfiBoundaryEvidence>,
  pub(super) schema_candidates: Vec<schema_synthesis::SchemaEvidenceCandidate>,
  pub(super) structural_candidates: type_coverage::StructuralCandidates,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowSourceReview {
  pub(super) rule_id: &'static str,
  pub(super) definition: String,
  pub(super) path: String,
  pub(super) message: String,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowTypeFinding {
  pub(super) definition: String,
  pub(super) kind: String,
  pub(super) intent: String,
  pub(super) path: String,
  pub(super) detail: String,
}

pub(super) struct StrictWorkflowTypeEvidence {
  pub(super) review_required: Vec<StrictWorkflowTypeFinding>,
  pub(super) retained_boundaries: Vec<StrictWorkflowTypeFinding>,
  pub(super) ffi_boundaries: Vec<type_coverage::FfiBoundaryEvidence>,
  pub(super) schema_candidates: Vec<schema_synthesis::SchemaEvidenceCandidate>,
  pub(super) structural_candidates: type_coverage::StructuralCandidates,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowVerification {
  pub(super) commands: Vec<Vec<String>>,
  pub(super) results: Vec<StrictWorkflowVerificationResult>,
  pub(super) external_commands: Vec<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowVerificationResult {
  pub(super) scope: String,
  pub(super) status: &'static str,
  pub(super) report: Value,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowResume {
  pub(super) revision: String,
  pub(super) apply_command: Vec<String>,
}

pub(super) fn strict_workflow_entries(snapshot: &Snapshot) -> Vec<StrictWorkflowEntry> {
  let mut entries = snapshot.entries.iter().collect::<Vec<_>>();
  entries.sort_by_key(|(name, _)| *name);
  entries
    .into_iter()
    .map(|(name, entry)| StrictWorkflowEntry {
      name: name.clone(),
      mode: entry.mode.as_str().to_owned(),
      target: entry.target.map(|target| target.as_str()).unwrap_or("unspecified").to_owned(),
      init_fn: entry.init_fn.clone(),
      reload_fn: entry.reload_fn.clone(),
      type_slots: entry.type_slots.iter().map(|(name, value)| (name.clone(), value.clone())).collect(),
    })
    .collect()
}

pub(super) fn strict_workflow_type_findings(snapshot: &Snapshot) -> Result<StrictWorkflowTypeEvidence, String> {
  let options = WeakTypesCommand {
    ns: None,
    ns_prefix: None,
    deps: false,
    only: None,
    coverage_level: None,
    intent: None,
    summary_only: false,
    format: "json".to_owned(),
    ffi_evidence: true,
    schema_evidence: true,
    incremental: false,
  };
  let mut review_required = Vec::new();
  let mut retained_boundaries = Vec::new();
  let rows = collect_rows_by_definition_entry(
    || type_coverage::collect_weak_type_rows(&options, snapshot),
    |row| (row.ns.as_str(), row.def.as_str()),
  )?;
  for row in rows {
    let definition = format!("{}/{}", row.ns, row.def);
    for occurrence in row.occurrences {
      let finding = StrictWorkflowTypeFinding {
        definition: definition.clone(),
        kind: occurrence.kind.as_str().to_owned(),
        intent: occurrence.intent.as_str().to_owned(),
        path: occurrence.path,
        detail: occurrence.detail,
      };
      match occurrence.intent {
        type_coverage::WeakTypeIntent::Unresolved
        | type_coverage::WeakTypeIntent::ExplicitUnsafe
        | type_coverage::WeakTypeIntent::JsFfiNonHost => review_required.push(finding),
        type_coverage::WeakTypeIntent::IntentionalJsFfi
        | type_coverage::WeakTypeIntent::IntentionalTypeSlotDynamic
        | type_coverage::WeakTypeIntent::IntentionalDecode
        | type_coverage::WeakTypeIntent::IntentionalOpen => retained_boundaries.push(finding),
        type_coverage::WeakTypeIntent::IntentionalMacroSyntax | type_coverage::WeakTypeIntent::DeclaredUnit => {}
      }
    }
  }
  for findings in [&mut review_required, &mut retained_boundaries] {
    findings.sort_by(|left, right| {
      left
        .definition
        .cmp(&right.definition)
        .then(left.path.cmp(&right.path))
        .then(left.kind.cmp(&right.kind))
        .then(left.intent.cmp(&right.intent))
    });
  }
  let ffi_boundaries = type_coverage::collect_ffi_boundary_evidence(&options, snapshot)?;
  let schema_candidates = type_coverage::collect_schema_candidates(&options, snapshot)?;
  let structural_candidates = type_coverage::collect_structural_candidates(&options, snapshot)?;
  Ok(StrictWorkflowTypeEvidence {
    review_required,
    retained_boundaries,
    ffi_boundaries,
    schema_candidates,
    structural_candidates,
  })
}

pub(super) fn strict_workflow_commands(snapshot_file: &str, snapshot: &Snapshot) -> Vec<(String, Vec<String>)> {
  let mut commands = Vec::new();
  let mut entries = snapshot.entries.keys().cloned().collect::<Vec<_>>();
  entries.sort();
  for entry in entries {
    commands.push((
      format!("entry:{entry}"),
      vec![
        snapshot_file.to_owned(),
        "--entry".to_owned(),
        entry,
        "--check-only".to_owned(),
        "--keep-going".to_owned(),
        "--format".to_owned(),
        "json".to_owned(),
        "--tips-level".to_owned(),
        "none".to_owned(),
      ],
    ));
  }
  let mut profiles = snapshot.verification.profiles.keys().cloned().collect::<Vec<_>>();
  profiles.sort();
  for profile in profiles {
    commands.push((
      format!("profile:{profile}"),
      vec![
        snapshot_file.to_owned(),
        "--tips-level".to_owned(),
        "none".to_owned(),
        "analyze".to_owned(),
        "verify".to_owned(),
        "--profile".to_owned(),
        profile,
        "--format".to_owned(),
        "json".to_owned(),
      ],
    ));
  }
  commands
}

pub(super) fn run_strict_workflow_verification(
  commands: &[(String, Vec<String>)],
) -> Result<Vec<StrictWorkflowVerificationResult>, String> {
  let executable = std::env::current_exe().map_err(|error| format!("Failed to locate current Calcit executable: {error}"))?;
  let mut results = Vec::new();
  for (scope, arguments) in commands {
    let output = Command::new(&executable)
      .args(arguments)
      .output()
      .map_err(|error| format!("Failed to run strict workflow verification for `{scope}`: {error}"))?;
    results.push(strict_workflow_verification_result(
      scope,
      output.status.success(),
      &output.stdout,
      &output.stderr,
    ));
  }
  Ok(results)
}

pub(super) fn strict_workflow_verification_result(
  scope: &str,
  succeeded: bool,
  stdout: &[u8],
  stderr: &[u8],
) -> StrictWorkflowVerificationResult {
  let parsed = serde_json::from_slice::<Value>(stdout)
    .map_err(|error| error.to_string())
    .and_then(|report| {
      if report["data"]["status"].is_string() && report["diagnostics"].is_array() {
        Ok(report)
      } else {
        Err("missing verification data.status or diagnostics array".to_owned())
      }
    });
  let report = parsed.unwrap_or_else(|error| {
    serde_json::json!({
      "schema_version": 1,
      "command": "fix.workflow.verify",
      "data": null,
      "diagnostics": [{
        "code": "E_WORKFLOW_OUTPUT",
        "phase": "verification",
        "severity": "error",
        "message": format!("Expected one JSON report from `{scope}`: {error}"),
        "stderr": String::from_utf8_lossy(stderr),
      }],
    })
  });
  // A successful process is insufficient when its report failed or was lost.
  let passed = succeeded
    && report["data"]["status"] == "passed"
    && report["diagnostics"]
      .as_array()
      .is_some_and(|diagnostics| diagnostics.iter().all(|diagnostic| diagnostic["severity"] != "error"));
  StrictWorkflowVerificationResult {
    scope: scope.to_owned(),
    status: if passed { "passed" } else { "failed" },
    report,
  }
}

pub(super) fn strict_verification_exit(failed: bool) -> Result<(), String> {
  if failed {
    Err("Strict project workflow verification failed; inspect the structured workflow results.".to_owned())
  } else {
    Ok(())
  }
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowMacroDiagnosticLocation {
  pub(super) ns: String,
  pub(super) def: String,
  pub(super) coord: Vec<u16>,
}

#[derive(Debug, Serialize)]
pub(super) struct StrictWorkflowMacroDiagnostic {
  pub(super) r#macro: String,
  pub(super) definition: String,
  pub(super) path: String,
  pub(super) location: StrictWorkflowMacroDiagnosticLocation,
  pub(super) message: String,
  pub(super) count: usize,
}

/// Deduplicate locatable compile-time project macro diagnostics by
/// `(macro, location, message)` in first-seen order while preserving exact text
/// and occurrence counts.
pub(super) fn summarize_macro_diagnostics(
  captured: Vec<crate::injection::CapturedMacroDiagnostic>,
) -> Vec<StrictWorkflowMacroDiagnostic> {
  let mut entries = Vec::<StrictWorkflowMacroDiagnostic>::new();
  let mut indices = HashMap::<(String, String, String, Vec<u16>, String), usize>::new();
  for item in captured {
    let ns = item.location.ns.to_string();
    let def = item.location.def.to_string();
    let coord = item.location.coord.to_vec();
    let key = (
      item.macro_name.clone(),
      ns.clone(),
      def.clone(),
      coord.clone(),
      item.message.clone(),
    );
    if let Some(&idx) = indices.get(&key) {
      entries[idx].count += 1;
    } else {
      let path = if coord.is_empty() {
        "code".to_owned()
      } else {
        let path_indices = coord.iter().copied().map(usize::from).collect::<Vec<_>>();
        format!("code{}", format_path(&path_indices))
      };
      let definition = format!("{ns}/{def}");
      let idx = entries.len();
      entries.push(StrictWorkflowMacroDiagnostic {
        r#macro: item.macro_name,
        definition,
        path,
        location: StrictWorkflowMacroDiagnosticLocation { ns, def, coord },
        message: item.message,
        count: 1,
      });
      indices.insert(key, idx);
    }
  }
  entries
}

pub(super) fn strict_verification_summary(result: &StrictWorkflowVerificationResult) -> Value {
  let mut summary = serde_json::json!({"scope": result.scope, "status": result.status});
  if result.status == "failed" {
    let report = &result.report;
    summary["diagnostics"] = report["diagnostics"].clone();
    if let Some(definitions) = report["data"]["definitions"].as_array() {
      summary["definitions"] = Value::Array(definitions.clone());
    }
    if let Some(checks) = report["data"]["checks"].as_array() {
      summary["checks"] = checks.iter().filter(|check| check["status"] != "passed").cloned().collect();
    }
    if let Some(diagnostics) = report["data"]["preflight"]["diagnostics"].as_array() {
      summary["preflight_diagnostics"] = Value::Array(diagnostics.clone());
    }
  }
  summary
}
