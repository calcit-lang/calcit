mod attached_tests;
mod checker;
mod graph;
mod multi_entry;
mod reachability;
mod report;
mod schema_context;
#[cfg(test)]
mod tests;
mod types;

use std::collections::HashSet;

use calcit_core::ProgramEntries;
use calcit_core::calcit::LocatedWarning;
use calcit_core::snapshot;

use crate::cli_handlers::{StructuredOutputFormat, format_json_value_as_edn};

pub use self::attached_tests::check_attached_tests_plain;
pub(crate) use self::multi_entry::for_each_typed_ir_entry_context;
pub use self::reachability::AllDefsScope;
pub(crate) use self::reachability::{
  NonJsReachabilityOptions, collect_isolated_fallback_js_targets, collect_non_js_reachable_definitions, is_js_target,
  schema_declares_js_ffi_feature,
};

use self::attached_tests::check_attached_tests;
use self::checker::{JsIsolationContext, advisory_diagnostic, apply_broad_type_errors, push_unique_warning, run_graph_pass};
use self::graph::reachable_definitions;
use self::multi_entry::run_multi_entry_all_defs;
use self::report::{apply_root_cause_filter, compact_check_data, format_compact_diagnostic, print_human, print_human_compact};
use self::schema_context::attach_schema_context;
use self::types::{CheckData, CheckSummary};

#[allow(clippy::too_many_arguments)]
pub fn run(
  entries: &ProgramEntries,
  raw_format: &str,
  all_defs: Option<&AllDefsScope>,
  summary_only: bool,
  failures_only: bool,
  root_cause_only: bool,
  include_schemas: bool,
  attached_tests_scope: Option<(&snapshot::Snapshot, &HashSet<String>)>,
) -> Result<(), String> {
  let format = StructuredOutputFormat::parse(raw_format, "check-only")?;
  let _output_guard = crate::ProgramOutputGuard::new(format != StructuredOutputFormat::Human, false);
  let (checked_entries, mut results, mut advisories) = match all_defs {
    Some(scope) if scope.has_multiple_targets() => {
      let outcome = run_multi_entry_all_defs(scope)?;
      (outcome.entries, outcome.results, outcome.advisories)
    }
    _ => {
      let (graph, definitions) = reachable_definitions(entries, all_defs)?;
      let isolation = all_defs.and_then(|scope| {
        let reachability = scope.non_js_reachability.as_ref()?;
        scope.entry_contexts.first().map(|ctx| JsIsolationContext {
          non_js_reachable: &reachability.all_non_js,
          base_feature_policy: &ctx.feature_policy,
          declared_targets: Some(&scope.declared_targets),
        })
      });
      let (mut results, broad_type_errors, advisories) = run_graph_pass(&graph, &definitions, isolation);
      apply_broad_type_errors(&graph, &definitions, &mut results, &broad_type_errors);
      (
        vec![entries.init_fn.to_string(), entries.reload_fn.to_string()],
        results,
        advisories,
      )
    }
  };
  let include_tests = attached_tests_scope.is_some();
  if let Some((snapshot, project_namespaces)) = attached_tests_scope {
    let (test_results, test_advisories) = check_attached_tests(snapshot, project_namespaces, entries)?;
    results.extend(test_results);
    for advisory in test_advisories {
      push_unique_warning(&mut advisories, advisory);
    }
  }
  let summary = CheckSummary {
    total: results.len(),
    passed: results.iter().filter(|result| result.status == "passed").count(),
    failed: results.iter().filter(|result| result.status == "failed").count(),
    blocked: results.iter().filter(|result| result.status == "blocked").count(),
    cascaded: results.iter().filter(|result| result.status == "cascaded").count(),
  };
  let passed = summary.failed == 0 && summary.blocked == 0 && summary.cascaded == 0;
  let data = CheckData {
    status: if passed { "passed" } else { "failed" },
    scope: if all_defs.is_some() { "all-defs" } else { "reachable" },
    root_cause_only: false,
    include_schemas: false,
    include_tests,
    suppressed_downstream: None,
    entries: checked_entries,
    summary,
    root_cause_groups: Vec::new(),
    definitions: results,
    schemas: Vec::new(),
    advisories: advisories.iter().map(advisory_diagnostic).collect(),
  };
  let mut data = if root_cause_only { apply_root_cause_filter(data) } else { data };
  if include_schemas {
    attach_schema_context(&mut data);
  }

  if summary_only {
    let compact = compact_check_data(&data, failures_only);
    let envelope = serde_json::json!({
      "schema_version": 1,
      "command": "check-only",
      "data": compact,
      "diagnostics": [],
    });
    match format {
      StructuredOutputFormat::Human => {
        print_human_compact(&compact);
        if !compact.advisories.is_empty() {
          eprintln!("\nNotes: ({} notes, the check still passes)", compact.advisories.len());
          for advisory in &compact.advisories {
            eprintln!("- {}", format_compact_diagnostic(advisory));
          }
        }
      }
      StructuredOutputFormat::Edn => println!("{}", format_json_value_as_edn(&envelope)?),
      StructuredOutputFormat::Json => println!("{envelope}"),
    }
  } else {
    let envelope = serde_json::json!({
      "schema_version": 1,
      "command": "check-only",
      "data": data,
      "diagnostics": [],
    });
    match format {
      StructuredOutputFormat::Human => {
        print_human(&data);
        // Advisories never fail the check; stderr matches the plain check-only Notes.
        if !advisories.is_empty() {
          eprintln!("\nNotes: ({} notes, the check still passes)", advisories.len());
          LocatedWarning::print_list(&advisories);
        }
      }
      StructuredOutputFormat::Edn => println!("{}", format_json_value_as_edn(&envelope)?),
      StructuredOutputFormat::Json => println!("{envelope}"),
    }
  }

  if passed {
    Ok(())
  } else {
    Err(format!(
      "Strict check found {} failed, {} blocked, and {} cascaded definition(s)",
      data.summary.failed, data.summary.blocked, data.summary.cascaded
    ))
  }
}
