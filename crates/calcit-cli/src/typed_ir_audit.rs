use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};

use calcit_core::calcit::LocatedWarning;
use calcit_core::call_stack::CallStackList;
use calcit_core::perceus_rc::{PerceusStats, PerceusVerifyError, lower_perceus_program, verify_perceus_program};
use calcit_core::typed_ir::{TypedIrAudit, audit_static_core_ir, lower_compiled_program};
use calcit_core::typed_ir_lint::{CoreLintError, CoreLintErrorKind, CoreLintReport, lint_typed_program};
use calcit_core::{program, runner, snapshot};
use serde::Serialize;

use crate::cli_args::TypedIrCommand;
use crate::cli_handlers::StructuredOutputFormat;
use crate::type_coverage;

const TYPED_IR_AUDIT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize)]
struct TypedIrAuditSection {
  clean: bool,
  definitions: usize,
  expressions: usize,
  findings_count: usize,
  dynamic_expressions: Vec<String>,
  opaque_expressions: Vec<String>,
  js_host_boundary_expressions: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct CoreLintErrorEntry {
  owner: String,
  kind: CoreLintErrorKind,
  message: String,
}

#[derive(Debug, Clone, Serialize)]
struct CoreLintSection {
  verified: bool,
  error_count: usize,
  definitions_checked: usize,
  functions_checked: usize,
  expressions_checked: usize,
  errors: Vec<CoreLintErrorEntry>,
}

#[derive(Debug, Clone, Serialize)]
struct PerceusErrorEntry {
  owner: String,
  message: String,
}

#[derive(Debug, Clone, Serialize)]
struct PerceusSection {
  verified: bool,
  functions_analyzed: usize,
  total_dups: usize,
  total_drops: usize,
  total_reuses: usize,
  scalar_elided_ops: usize,
  errors: Vec<PerceusErrorEntry>,
}

#[derive(Debug, Clone, Serialize)]
struct TypedIrReport {
  status: &'static str,
  namespaces: Vec<String>,
  audit: TypedIrAuditSection,
  core_lint: CoreLintSection,
  perceus: PerceusSection,
}

impl TypedIrReport {
  fn from_results(
    namespaces: Vec<String>,
    audit: TypedIrAudit,
    lint_report: CoreLintReport,
    lint_errors: Vec<CoreLintError>,
    stats: PerceusStats,
    perceus_errors: Vec<PerceusVerifyError>,
  ) -> Self {
    let clean = audit.is_clean_static_core();
    let findings_count = audit.dynamic_expressions.len() + audit.opaque_expressions.len() + audit.js_host_boundary_expressions.len();
    let core_lint_verified = lint_errors.is_empty();
    let error_count = lint_errors.len();
    let perceus_verified = perceus_errors.is_empty();
    let status = if clean && core_lint_verified && perceus_verified {
      "passed"
    } else {
      "failed"
    };

    Self {
      status,
      namespaces,
      audit: TypedIrAuditSection {
        clean,
        definitions: audit.definitions,
        expressions: audit.expressions,
        findings_count,
        dynamic_expressions: audit.dynamic_expressions,
        opaque_expressions: audit.opaque_expressions,
        js_host_boundary_expressions: audit.js_host_boundary_expressions,
      },
      core_lint: CoreLintSection {
        verified: core_lint_verified,
        error_count,
        definitions_checked: lint_report.definitions_checked,
        functions_checked: lint_report.functions_checked,
        expressions_checked: lint_report.expressions_checked,
        errors: lint_errors
          .into_iter()
          .map(|err| CoreLintErrorEntry {
            owner: err.owner,
            kind: err.kind,
            message: err.message,
          })
          .collect(),
      },
      perceus: PerceusSection {
        verified: perceus_verified,
        functions_analyzed: stats.functions_analyzed,
        total_dups: stats.total_dups,
        total_drops: stats.total_drops,
        total_reuses: stats.total_reuses,
        scalar_elided_ops: stats.scalar_elided_ops,
        errors: perceus_errors
          .into_iter()
          .map(|error| PerceusErrorEntry {
            owner: error.owner,
            message: error.message,
          })
          .collect(),
      },
    }
  }

  fn is_clean(&self) -> bool {
    self.audit.clean && self.core_lint.verified && self.perceus.verified
  }
}

fn print_human(report: &TypedIrReport, revision: &str) {
  println!("# Typed Core IR & Perceus RC Analysis");
  println!();
  println!("- revision: {revision}");
  println!("- namespaces: {}", report.namespaces.join(", "));
  println!("- status: {}", report.status);
  println!();
  println!("## Static-Core IR Audit");
  println!("- clean: {}", report.audit.clean);
  println!("- definitions: {}", report.audit.definitions);
  println!("- expressions: {}", report.audit.expressions);
  println!("- findings: {}", report.audit.findings_count);
  if !report.audit.dynamic_expressions.is_empty() {
    println!("- dynamic expressions:");
    for location in &report.audit.dynamic_expressions {
      println!("  - {location}");
    }
  }
  if !report.audit.opaque_expressions.is_empty() {
    println!("- opaque expressions:");
    for location in &report.audit.opaque_expressions {
      println!("  - {location}");
    }
  }
  if !report.audit.js_host_boundary_expressions.is_empty() {
    println!("- js host boundary expressions:");
    for location in &report.audit.js_host_boundary_expressions {
      println!("  - {location}");
    }
  }
  println!();
  println!("## Core Lint Type Verification");
  println!("- verified: {}", report.core_lint.verified);
  println!("- error count: {}", report.core_lint.error_count);
  println!("- definitions checked: {}", report.core_lint.definitions_checked);
  println!("- functions checked: {}", report.core_lint.functions_checked);
  println!("- expressions checked: {}", report.core_lint.expressions_checked);
  if !report.core_lint.errors.is_empty() {
    println!("- lint errors:");
    for error in &report.core_lint.errors {
      println!("  - {} [{}]: {}", error.owner, error.kind, error.message);
    }
  }
  println!();
  println!("## Perceus RC & In-Place Reuse");
  println!("- verified: {}", report.perceus.verified);
  println!("- functions analyzed: {}", report.perceus.functions_analyzed);
  println!("- total dups: {}", report.perceus.total_dups);
  println!("- total drops: {}", report.perceus.total_drops);
  println!("- total reuses: {}", report.perceus.total_reuses);
  println!("- scalar elided ops: {}", report.perceus.scalar_elided_ops);
  if !report.perceus.errors.is_empty() {
    println!("- verification errors:");
    for error in &report.perceus.errors {
      println!("  - {}: {}", error.owner, error.message);
    }
  }
}

/// Lower selected namespaces through Typed Core IR, Core Lint, and Perceus RC
/// analysis, then print the audit and verification summary in human, EDN, or JSON format.
pub fn run(options: &TypedIrCommand, snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) -> Result<(), String> {
  let output_format = StructuredOutputFormat::parse(&options.format, "analyze typed-ir")?;
  let _output_guard = crate::ProgramOutputGuard::new(output_format != StructuredOutputFormat::Human, false);

  let target_namespaces: BTreeSet<String> = if let Some(ns) = &options.ns {
    if !snapshot.files.contains_key(ns) {
      return Err(format!("Namespace `{ns}` not found in snapshot."));
    }
    BTreeSet::from([ns.clone()])
  } else {
    project_namespaces.iter().filter(|ns| !ns.ends_with(".$meta")).cloned().collect()
  };

  let mut revision_ids = Vec::new();
  for ns in &target_namespaces {
    if let Some(file) = snapshot.files.get(ns) {
      let mut def_names: Vec<&String> = file.defs.keys().collect();
      def_names.sort();
      for def_name in def_names {
        revision_ids.push((ns.clone(), def_name.clone()));
      }
    }
  }
  let revision = type_coverage::analysis_revision(snapshot, &revision_ids)?;

  let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(Vec::new());
  let call_stack = CallStackList::default();
  for ns in &target_namespaces {
    if let Some(file) = snapshot.files.get(ns) {
      let mut def_names: Vec<&String> = file.defs.keys().collect();
      def_names.sort();
      for def_name in def_names {
        runner::preprocess::ensure_ns_def_compiled(ns, def_name, &warnings, &call_stack)
          .map_err(|failure| format!("Failed to preprocess `{ns}/{def_name}`: {}", failure.msg))?;
      }
    }
  }

  let target_ns_set: HashSet<String> = target_namespaces.iter().cloned().collect();
  let compiled = program::clone_compiled_program_snapshot()?;
  let typed_program = lower_compiled_program(&compiled, Some(&target_ns_set))?;
  let audit = audit_static_core_ir(&typed_program);
  let (lint_report, lint_errors) = lint_typed_program(&typed_program);
  let perceus_program = lower_perceus_program(&typed_program);
  let perceus_errors = match verify_perceus_program(&perceus_program) {
    Ok(()) => Vec::new(),
    Err(errors) => errors,
  };

  let report = TypedIrReport::from_results(
    target_namespaces.into_iter().collect(),
    audit,
    lint_report,
    lint_errors,
    perceus_program.stats,
    perceus_errors,
  );

  match output_format {
    StructuredOutputFormat::Human => print_human(&report, &revision),
    StructuredOutputFormat::Edn | StructuredOutputFormat::Json => {
      let envelope = serde_json::json!({
        "schema_version": TYPED_IR_AUDIT_SCHEMA_VERSION,
        "command": "analyze.typed-ir",
        "revision": revision,
        "data": {
          "status": report.status,
          "filters": {
            "ns": options.ns,
            "strict": options.strict,
          },
          "namespaces": report.namespaces,
          "audit": report.audit,
          "core_lint": report.core_lint,
          "perceus": report.perceus,
        },
        "diagnostics": [],
      });
      output_format.print_value(&envelope)?;
    }
  }

  if options.strict && !report.is_clean() {
    return Err(format!(
      "Typed Core IR strict audit failed: {} static-core finding(s), {} Core Lint error(s), {} Perceus verification error(s).",
      report.audit.findings_count,
      report.core_lint.error_count,
      report.perceus.errors.len()
    ));
  }

  Ok(())
}
