use std::collections::BTreeMap;

use super::checker::{merge_definition_result, take_definition_outcome};
use super::report::{apply_root_cause_filter, compact_check_data, format_compact_diagnostic};
use super::types::{CheckData, CheckDiagnostic, CheckSummary, DefinitionResult};

fn diagnostic(message: &str, definition: &str) -> CheckDiagnostic {
  CheckDiagnostic {
    severity: "error",
    code: None,
    message: message.to_owned(),
    definition: definition.to_owned(),
    path: Vec::new(),
    hint: None,
    expected: None,
    actual: None,
    provenance: Vec::new(),
    snippet: None,
    caller: None,
    callee: None,
  }
}

#[test]
fn failed_definition_retains_its_cascaded_diagnostics() {
  let definition = "app.main/failing".to_owned();
  let mut confirmed = BTreeMap::from([(definition.clone(), vec![diagnostic("own error", &definition)])]);
  let mut cascaded = BTreeMap::from([(definition.clone(), vec![diagnostic("dependency error", "app.main/dependency")])]);

  let (status, blocked_by, diagnostics) =
    take_definition_outcome(&definition, &mut confirmed, &mut cascaded, &["app.main/dependency".to_owned()]);

  assert_eq!(status, "failed");
  assert!(blocked_by.is_empty());
  assert_eq!(diagnostics.len(), 2);
  assert!(confirmed.is_empty());
  assert!(cascaded.is_empty());
}

#[test]
fn merging_definition_results_prefers_failure_over_pass_or_blocked() {
  let mut shared = DefinitionResult {
    definition: "app.shared/helper".to_owned(),
    status: "passed",
    blocked_by: vec![],
    diagnostics: vec![],
  };
  merge_definition_result(
    &mut shared,
    DefinitionResult {
      definition: "app.shared/helper".to_owned(),
      status: "blocked",
      blocked_by: vec!["app.shared/dep".to_owned()],
      diagnostics: vec![],
    },
  );
  assert_eq!(shared.status, "blocked");
  assert_eq!(shared.blocked_by, vec!["app.shared/dep".to_owned()]);

  merge_definition_result(
    &mut shared,
    DefinitionResult {
      definition: "app.shared/helper".to_owned(),
      status: "failed",
      blocked_by: vec![],
      diagnostics: vec![diagnostic("target mismatch", "app.shared/helper")],
    },
  );
  assert_eq!(shared.status, "failed");
  assert!(shared.blocked_by.is_empty());
  assert_eq!(shared.diagnostics.len(), 1);
}

#[test]
fn compact_check_data_omits_passed_and_keeps_failure_paths_and_blockers() {
  let mut own_diag = diagnostic("type mismatch details", "app.main/failing");
  own_diag.code = Some("E_TYPE_MISMATCH".to_owned());
  own_diag.path = vec![1, 2];
  own_diag.hint = Some("use deftype instead".to_owned());
  let mut foreign_diag = diagnostic("dependency mismatch", "app.main/dependency");
  foreign_diag.code = Some("E_FN_RETURN_UNPROVEN".to_owned());
  foreign_diag.path = vec![0];
  let mut advisory = diagnostic("open family note", "app.main/ok");
  advisory.severity = "note";
  advisory.code = Some("W_OPEN_FAMILY".to_owned());
  advisory.path = vec![3];
  advisory.hint = Some("narrow to concrete struct".to_owned());

  let data = CheckData {
    status: "failed",
    scope: "all-defs",
    root_cause_only: false,
    include_schemas: false,
    include_tests: false,
    suppressed_downstream: None,
    entries: vec!["app.main/main!".to_owned()],
    summary: CheckSummary {
      total: 3,
      passed: 1,
      failed: 1,
      blocked: 1,
      cascaded: 0,
    },
    root_cause_groups: Vec::new(),
    definitions: vec![
      DefinitionResult {
        definition: "app.main/ok".to_owned(),
        status: "passed",
        blocked_by: vec![],
        diagnostics: vec![],
      },
      DefinitionResult {
        definition: "app.main/failing".to_owned(),
        status: "failed",
        blocked_by: vec![],
        diagnostics: vec![own_diag, foreign_diag],
      },
      DefinitionResult {
        definition: "app.main/caller".to_owned(),
        status: "blocked",
        blocked_by: vec!["app.main/failing".to_owned()],
        diagnostics: vec![],
      },
    ],
    schemas: Vec::new(),
    advisories: vec![advisory],
  };

  let compact = compact_check_data(&data, false);
  assert!(compact.summary_only);
  assert_eq!(compact.summary.total, 3);
  assert_eq!(compact.summary.passed, 1);
  assert_eq!(compact.definitions.len(), 2);
  assert_eq!(compact.definitions[0].definition, "app.main/failing");
  assert_eq!(compact.definitions[0].diagnostics.len(), 2);
  assert_eq!(compact.definitions[0].diagnostics[0].code.as_deref(), Some("E_TYPE_MISMATCH"));
  assert_eq!(compact.definitions[0].diagnostics[0].message, "type mismatch details");
  assert_eq!(compact.definitions[0].diagnostics[0].hint.as_deref(), Some("use deftype instead"));
  assert_eq!(compact.definitions[0].diagnostics[0].definition, None);
  assert_eq!(compact.definitions[0].diagnostics[0].path, vec![1, 2]);
  assert_eq!(compact.definitions[0].diagnostics[1].message, "dependency mismatch");
  assert_eq!(compact.definitions[0].diagnostics[1].hint, None);
  assert_eq!(
    compact.definitions[0].diagnostics[1].definition.as_deref(),
    Some("app.main/dependency")
  );
  assert_eq!(compact.definitions[1].definition, "app.main/caller");
  assert_eq!(compact.definitions[1].blocked_by, vec!["app.main/failing".to_owned()]);
  assert_eq!(compact.advisories.len(), 1);
  assert_eq!(compact.advisories[0].definition.as_deref(), Some("app.main/ok"));
  assert_eq!(compact.advisories[0].message, "open family note");
  assert_eq!(compact.advisories[0].hint.as_deref(), Some("narrow to concrete struct"));
  assert_eq!(
    format_compact_diagnostic(&compact.definitions[0].diagnostics[0]),
    "error `E_TYPE_MISMATCH` @1.2: type mismatch details (hint: use deftype instead)"
  );
  assert_eq!(
    format_compact_diagnostic(&compact.advisories[0]),
    "note `W_OPEN_FAMILY` in `app.main/ok` @3: open family note (hint: narrow to concrete struct)"
  );
}

#[test]
fn root_cause_filter_suppresses_downstream_and_groups_repeated_diagnostics() {
  let mut diag_a = diagnostic("type mismatch: expected Number, got String", "app.main/root-a");
  diag_a.code = Some("E_TYPE_MISMATCH".to_owned());
  diag_a.path = vec![1, 2];
  diag_a.hint = Some("pass a Number".to_owned());

  let mut diag_b = diagnostic("type mismatch: expected Number, got String", "app.main/root-b");
  diag_b.code = Some("E_TYPE_MISMATCH".to_owned());
  diag_b.path = vec![2, 1];
  diag_b.hint = Some("pass a Number".to_owned());

  let mut cascade_diag = diagnostic("cascaded error", "app.main/root-a");
  cascade_diag.code = Some("E_TYPE_MISMATCH".to_owned());

  let data = CheckData {
    status: "failed",
    scope: "all-defs",
    root_cause_only: false,
    include_schemas: false,
    include_tests: false,
    suppressed_downstream: None,
    entries: vec!["app.main/main!".to_owned()],
    summary: CheckSummary {
      total: 5,
      passed: 1,
      failed: 2,
      blocked: 1,
      cascaded: 1,
    },
    root_cause_groups: Vec::new(),
    definitions: vec![
      DefinitionResult {
        definition: "app.main/ok".to_owned(),
        status: "passed",
        blocked_by: vec![],
        diagnostics: vec![],
      },
      DefinitionResult {
        definition: "app.main/root-a".to_owned(),
        status: "failed",
        blocked_by: vec![],
        diagnostics: vec![diag_a],
      },
      DefinitionResult {
        definition: "app.main/root-b".to_owned(),
        status: "failed",
        blocked_by: vec![],
        diagnostics: vec![diag_b],
      },
      DefinitionResult {
        definition: "app.main/blocked-caller".to_owned(),
        status: "blocked",
        blocked_by: vec!["app.main/root-a".to_owned()],
        diagnostics: vec![],
      },
      DefinitionResult {
        definition: "app.main/cascaded-caller".to_owned(),
        status: "cascaded",
        blocked_by: vec![],
        diagnostics: vec![cascade_diag],
      },
    ],
    schemas: Vec::new(),
    advisories: vec![],
  };

  let filtered = apply_root_cause_filter(data);
  assert!(filtered.root_cause_only);
  assert_eq!(filtered.suppressed_downstream, Some(2));
  assert_eq!(filtered.summary.total, 5);
  assert_eq!(filtered.summary.blocked, 1);
  assert_eq!(filtered.summary.cascaded, 1);
  assert_eq!(filtered.definitions.len(), 2);
  assert!(filtered.definitions.iter().all(|row| row.status == "failed"));
  assert_eq!(filtered.root_cause_groups.len(), 1);
  assert_eq!(filtered.root_cause_groups[0].count, 2);
  assert_eq!(filtered.root_cause_groups[0].code.as_deref(), Some("E_TYPE_MISMATCH"));
  assert_eq!(filtered.root_cause_groups[0].locations.len(), 2);
  assert_eq!(filtered.root_cause_groups[0].locations[0].definition, "app.main/root-a");
  assert_eq!(filtered.root_cause_groups[0].locations[1].definition, "app.main/root-b");

  let compact = compact_check_data(&filtered, false);
  assert!(compact.root_cause_only);
  assert_eq!(compact.suppressed_downstream, Some(2));
  assert_eq!(compact.root_cause_groups, filtered.root_cause_groups);
  assert_eq!(compact.definitions.len(), 2);
}
