use std::collections::{BTreeSet, HashSet};

use calcit_core::perceus_rc::{PerceusStats, PerceusVerifyError, lower_perceus_program, verify_perceus_program};
use calcit_core::typed_ir::{
  TypedDefKind, TypedExportKind, TypedIrAudit, TypedProgram, audit_static_core_ir, audit_typed_js_target_ir, extract_audit_owner,
  lower_compiled_program,
};
use calcit_core::typed_ir_lint::{CoreLintError, CoreLintErrorKind, CoreLintReport, lint_typed_program, lint_typed_program_for_js};
use calcit_core::typed_ir_opt::{TypedIrOptStats, optimize_typed_program};
use calcit_core::{program, snapshot};
use serde::Serialize;

use crate::cli_args::TypedIrCommand;
use crate::cli_handlers::StructuredOutputFormat;
use crate::type_coverage;

const TYPED_IR_AUDIT_SCHEMA_VERSION: u32 = 1;

const REMEDY_DYNAMIC: &str = "Add explicit static schema/type annotations, or wrap genuinely open runtime values in closed `Any` (`any:box` / `any:downcast` -> `Option<T>`).";
const REMEDY_OPAQUE: &str = "Declare a `defexternal` host trait and narrow at the boundary via non-throwing `try-js-cast` (`Option<H>`) or checked `js-cast`, or isolate host interop in `:js-ffi` bindings (`ns :import`, `JsString`, `JsCallable`).";
const REMEDY_JS_HOST_BOUNDARY_PORTABLE: &str = "Authorized `:js-ffi` boundaries are valid for Typed Core JS (`calcit js`); for portable WASI/WASM static-core modules, move host interop into `:js-ffi` adapter namespaces.";
const REMEDY_JS_HOST_BOUNDARY_UNAUTHORIZED: &str = "Add `(:features :js-ffi)` to the function schema (or move host interop into an authorized `:js-ffi` adapter namespace) before compiling with `calcit js`.";
const REMEDY_WASM_IMPORT: &str = "Move `defwasm-import` declarations into a WASM/WASI host adapter namespace, and provide a `:js-ffi` adapter (`ns :import`, `defexternal`, or `:ffi :js`) for Typed Core JS (`calcit js`).";

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
enum AuditFindingKind {
  Dynamic,
  Opaque,
  JsHostBoundary,
  UnauthorizedJsHostBoundary,
  WasmImport,
}

impl AuditFindingKind {
  const fn as_str(self) -> &'static str {
    match self {
      Self::Dynamic => "dynamic",
      Self::Opaque => "opaque",
      Self::JsHostBoundary => "js-host-boundary",
      Self::UnauthorizedJsHostBoundary => "unauthorized-js-host-boundary",
      Self::WasmImport => "wasm-import",
    }
  }

  const fn remedy(self) -> &'static str {
    match self {
      Self::Dynamic => REMEDY_DYNAMIC,
      Self::Opaque => REMEDY_OPAQUE,
      Self::JsHostBoundary => REMEDY_JS_HOST_BOUNDARY_PORTABLE,
      Self::UnauthorizedJsHostBoundary => REMEDY_JS_HOST_BOUNDARY_UNAUTHORIZED,
      Self::WasmImport => REMEDY_WASM_IMPORT,
    }
  }
}

#[derive(Debug, Clone, Serialize)]
struct AuditFindingEntry {
  owner: String,
  kind: AuditFindingKind,
  remedy: &'static str,
}

#[derive(Debug, Clone, Serialize)]
struct TypedIrAuditSection {
  clean: bool,
  definitions: usize,
  expressions: usize,
  findings_count: usize,
  dynamic_expressions: Vec<String>,
  opaque_expressions: Vec<String>,
  js_host_boundary_expressions: Vec<String>,
  findings: Vec<AuditFindingEntry>,
}

#[derive(Debug, Clone, Serialize)]
struct JsTargetReadinessSection {
  ready: bool,
  audit_clean: bool,
  findings_count: usize,
  dynamic_expressions: Vec<String>,
  opaque_expressions: Vec<String>,
  unauthorized_js_host_boundary_expressions: Vec<String>,
  wasm_import_expressions: Vec<String>,
  allowed_js_host_boundary_count: usize,
  blocking_lint_error_count: usize,
  findings: Vec<AuditFindingEntry>,
}

#[derive(Debug, Clone, Serialize)]
struct CoreLintErrorEntry {
  owner: String,
  kind: CoreLintErrorKind,
  message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  location: Option<calcit_core::calcit::NodeLocation>,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  location_inherited: bool,
  remedy: &'static str,
}

#[derive(Debug, Clone, Serialize)]
struct CoreLintSection {
  verified: bool,
  error_count: usize,
  js_host_boundary_count: usize,
  blocking_error_count: usize,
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
  error_count: usize,
  functions_analyzed: usize,
  total_dups: usize,
  total_drops: usize,
  total_reuses: usize,
  scalar_elided_ops: usize,
  borrowed_params: usize,
  errors: Vec<PerceusErrorEntry>,
}

#[derive(Debug, Clone, Serialize)]
struct TypedIrBlockerCounts {
  dynamic: usize,
  opaque: usize,
  js_ffi: usize,
  unauthorized_js_ffi: usize,
  wasm_import: usize,
  core_lint_errors: usize,
  core_lint_blocking_errors: usize,
  perceus_errors: usize,
}

#[derive(Debug, Clone, Serialize)]
struct TypedIrSummarySection {
  total_definitions: usize,
  portable_ready_definitions: usize,
  js_target_ready_definitions: usize,
  blockers: TypedIrBlockerCounts,
}

#[derive(Debug, Clone, Serialize)]
struct TypedIrReport {
  status: &'static str,
  portable_ready: bool,
  js_target_ready: bool,
  namespaces: Vec<String>,
  summary: TypedIrSummarySection,
  audit: TypedIrAuditSection,
  js_target: JsTargetReadinessSection,
  core_lint: CoreLintSection,
  optimization: TypedIrOptStats,
  perceus: PerceusSection,
}

fn collect_audit_findings(
  dynamic_expressions: &[String],
  opaque_expressions: &[String],
  js_boundary_expressions: &[String],
  js_boundary_kind: AuditFindingKind,
  wasm_import_expressions: &[String],
) -> Vec<AuditFindingEntry> {
  let mut unique = BTreeSet::new();
  for site in dynamic_expressions {
    unique.insert((extract_audit_owner(site).to_owned(), AuditFindingKind::Dynamic));
  }
  for owner in opaque_expressions {
    unique.insert((owner.clone(), AuditFindingKind::Opaque));
  }
  for owner in js_boundary_expressions {
    unique.insert((owner.clone(), js_boundary_kind));
  }
  for owner in wasm_import_expressions {
    unique.insert((owner.clone(), AuditFindingKind::WasmImport));
  }
  unique
    .into_iter()
    .map(|(owner, kind)| AuditFindingEntry {
      owner,
      kind,
      remedy: kind.remedy(),
    })
    .collect()
}

fn collect_wasm_import_definitions(program: &TypedProgram) -> Vec<String> {
  let mut imports = Vec::new();
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      if let TypedDefKind::Function(func) = &def.kind
        && matches!(func.export_kind, TypedExportKind::WasmImport { .. })
      {
        imports.push(format!("{ns}/{name}"));
      }
    }
  }
  imports
}

/// Match `CoreLintError.owner` against `audit_typed_js_target_ir` unauthorized owners.
/// Audit records `ns/Impl` for `defimpl` definitions, whereas Core Lint reports `ns/Impl.method`.
fn is_unauthorized_js_lint_owner(lint_owner: &str, unauthorized_js_owners: &HashSet<&str>) -> bool {
  if unauthorized_js_owners.contains(lint_owner) {
    return true;
  }
  unauthorized_js_owners
    .iter()
    .any(|audit_owner| lint_owner.strip_prefix(audit_owner).is_some_and(|rest| rest.starts_with('.')))
}

const fn remedy_for_core_lint_error(kind: CoreLintErrorKind, unauthorized_js_boundary: bool) -> &'static str {
  match kind {
    CoreLintErrorKind::DynamicLeakage => REMEDY_DYNAMIC,
    CoreLintErrorKind::OpaqueNode => REMEDY_OPAQUE,
    CoreLintErrorKind::JsHostBoundary => {
      if unauthorized_js_boundary {
        REMEDY_JS_HOST_BOUNDARY_UNAUTHORIZED
      } else {
        REMEDY_JS_HOST_BOUNDARY_PORTABLE
      }
    }
    CoreLintErrorKind::UnboundLocal => {
      "Ensure all referenced local bindings are introduced in an enclosing `fn`, `let`, or `match` arm scope."
    }
    CoreLintErrorKind::UnresolvedGlobal => {
      "Import or define the referenced global symbol and ensure its namespace is loaded with an explicit static schema."
    }
    CoreLintErrorKind::TypeMismatch => {
      "Align expression and return types with declared schemas, using explicit `Option`/`Result` conversions instead of implicit coercions."
    }
    CoreLintErrorKind::ArityMismatch => {
      "Match the call argument count and generic type arguments to the callee's declared `Fn` schema."
    }
    CoreLintErrorKind::InvalidStructOp => {
      "Construct and access nominal structs via `defstruct` constructors and declared `:field` projections/updates."
    }
    CoreLintErrorKind::InvalidEnumOp => "Construct nominal enum values via declared `defenum` variant tags and matching payload types.",
    CoreLintErrorKind::InvalidMatch => {
      "Cover all `defenum` variants exhaustively (or add a `_` wildcard arm) with matching payload bindings."
    }
    CoreLintErrorKind::InvalidTraitOp => {
      "Declare a static top-level `defimpl` for `(Type, Trait)` and use object-safe traits for `(Dyn Trait)` / `dyn:box`."
    }
    CoreLintErrorKind::InvalidAnyOp => {
      "Box concrete closed values with `any:box` and recover them via `any:downcast` returning `Option<T>`."
    }
    CoreLintErrorKind::InvalidRecur => {
      "Keep `recur` in tail position with arguments matching the enclosing function's parameter count and types."
    }
  }
}

impl TypedIrReport {
  #[allow(clippy::too_many_arguments)]
  fn from_results(
    namespaces: Vec<String>,
    analyzed_defs: &BTreeSet<(String, String)>,
    audit: TypedIrAudit,
    js_audit: TypedIrAudit,
    wasm_import_expressions: Vec<String>,
    lint_report: CoreLintReport,
    lint_errors: Vec<CoreLintError>,
    js_lint_errors: Vec<CoreLintError>,
    optimization: TypedIrOptStats,
    stats: PerceusStats,
    perceus_errors: Vec<PerceusVerifyError>,
  ) -> Self {
    let clean = audit.is_clean_static_core();
    let findings_count = audit.dynamic_expressions.len() + audit.opaque_expressions.len() + audit.js_host_boundary_expressions.len();
    let audit_findings = collect_audit_findings(
      &audit.dynamic_expressions,
      &audit.opaque_expressions,
      &audit.js_host_boundary_expressions,
      AuditFindingKind::JsHostBoundary,
      &[],
    );

    let unauthorized_js_owners: HashSet<&str> = js_audit.js_host_boundary_expressions.iter().map(String::as_str).collect();
    let allowed_js_host_boundary_count = audit
      .js_host_boundary_expressions
      .len()
      .saturating_sub(js_audit.js_host_boundary_expressions.len());

    let core_lint_verified = lint_errors.is_empty();
    let error_count = lint_errors.len();
    let js_host_boundary_count = lint_errors
      .iter()
      .filter(|err| {
        err.kind == CoreLintErrorKind::JsHostBoundary && !is_unauthorized_js_lint_owner(&err.owner, &unauthorized_js_owners)
      })
      .count();
    let unauthorized_js_lint_count = lint_errors
      .iter()
      .filter(|err| err.kind == CoreLintErrorKind::JsHostBoundary && is_unauthorized_js_lint_owner(&err.owner, &unauthorized_js_owners))
      .count();
    let blocking_error_count = error_count.saturating_sub(js_host_boundary_count);
    let js_blocking_lint_error_count = js_lint_errors.len() + unauthorized_js_lint_count;

    let js_audit_clean = js_audit.is_clean_static_core() && wasm_import_expressions.is_empty();
    let js_findings_count = js_audit.dynamic_expressions.len()
      + js_audit.opaque_expressions.len()
      + js_audit.js_host_boundary_expressions.len()
      + wasm_import_expressions.len();
    let js_findings = collect_audit_findings(
      &js_audit.dynamic_expressions,
      &js_audit.opaque_expressions,
      &js_audit.js_host_boundary_expressions,
      AuditFindingKind::UnauthorizedJsHostBoundary,
      &wasm_import_expressions,
    );

    let perceus_error_count = perceus_errors.len();
    let perceus_verified = perceus_errors.is_empty();
    let portable_ready = clean && core_lint_verified && perceus_verified;
    let js_target_ready = js_audit_clean && js_blocking_lint_error_count == 0 && perceus_verified;
    let status = if portable_ready { "passed" } else { "failed" };

    let mut portable_blocked_defs = BTreeSet::new();
    let mut js_blocked_defs = BTreeSet::new();
    let record_owner = |set: &mut BTreeSet<String>, raw_owner: &str| {
      let owner = extract_audit_owner(raw_owner);
      if let Some((ns, def)) = resolve_owner_def(owner, analyzed_defs) {
        set.insert(format!("{ns}/{def}"));
      } else if !owner.is_empty() {
        set.insert(owner.to_owned());
      }
    };

    for site in &audit.dynamic_expressions {
      record_owner(&mut portable_blocked_defs, site);
    }
    for site in &audit.opaque_expressions {
      record_owner(&mut portable_blocked_defs, site);
    }
    for site in &audit.js_host_boundary_expressions {
      record_owner(&mut portable_blocked_defs, site);
    }
    for err in &lint_errors {
      record_owner(&mut portable_blocked_defs, &err.owner);
      if err.kind == CoreLintErrorKind::JsHostBoundary && is_unauthorized_js_lint_owner(&err.owner, &unauthorized_js_owners) {
        record_owner(&mut js_blocked_defs, &err.owner);
      }
    }
    for err in &perceus_errors {
      record_owner(&mut portable_blocked_defs, &err.owner);
      record_owner(&mut js_blocked_defs, &err.owner);
    }
    for site in &js_audit.dynamic_expressions {
      record_owner(&mut js_blocked_defs, site);
    }
    for site in &js_audit.opaque_expressions {
      record_owner(&mut js_blocked_defs, site);
    }
    for site in &js_audit.js_host_boundary_expressions {
      record_owner(&mut js_blocked_defs, site);
    }
    for site in &wasm_import_expressions {
      record_owner(&mut js_blocked_defs, site);
    }
    for err in &js_lint_errors {
      record_owner(&mut js_blocked_defs, &err.owner);
    }

    let total_definitions = audit.definitions;
    let summary = TypedIrSummarySection {
      total_definitions,
      portable_ready_definitions: total_definitions.saturating_sub(portable_blocked_defs.len()),
      js_target_ready_definitions: total_definitions.saturating_sub(js_blocked_defs.len()),
      blockers: TypedIrBlockerCounts {
        dynamic: audit.dynamic_expressions.len(),
        opaque: audit.opaque_expressions.len(),
        js_ffi: audit.js_host_boundary_expressions.len(),
        unauthorized_js_ffi: js_audit.js_host_boundary_expressions.len(),
        wasm_import: wasm_import_expressions.len(),
        core_lint_errors: error_count,
        core_lint_blocking_errors: blocking_error_count,
        perceus_errors: perceus_error_count,
      },
    };

    let lint_entries: Vec<CoreLintErrorEntry> = lint_errors
      .into_iter()
      .map(|err| {
        let unauthorized_js_boundary = is_unauthorized_js_lint_owner(&err.owner, &unauthorized_js_owners);
        let remedy = remedy_for_core_lint_error(err.kind, unauthorized_js_boundary);
        CoreLintErrorEntry {
          owner: err.owner,
          kind: err.kind,
          message: err.message,
          location: err.location,
          location_inherited: err.location_inherited,
          remedy,
        }
      })
      .collect();

    Self {
      status,
      portable_ready,
      js_target_ready,
      namespaces,
      summary,
      audit: TypedIrAuditSection {
        clean,
        definitions: audit.definitions,
        expressions: audit.expressions,
        findings_count,
        dynamic_expressions: audit.dynamic_expressions,
        opaque_expressions: audit.opaque_expressions,
        js_host_boundary_expressions: audit.js_host_boundary_expressions,
        findings: audit_findings,
      },
      js_target: JsTargetReadinessSection {
        ready: js_target_ready,
        audit_clean: js_audit_clean,
        findings_count: js_findings_count,
        dynamic_expressions: js_audit.dynamic_expressions,
        opaque_expressions: js_audit.opaque_expressions,
        unauthorized_js_host_boundary_expressions: js_audit.js_host_boundary_expressions,
        wasm_import_expressions,
        allowed_js_host_boundary_count,
        blocking_lint_error_count: js_blocking_lint_error_count,
        findings: js_findings,
      },
      core_lint: CoreLintSection {
        verified: core_lint_verified,
        error_count,
        js_host_boundary_count,
        blocking_error_count,
        definitions_checked: lint_report.definitions_checked,
        functions_checked: lint_report.functions_checked,
        expressions_checked: lint_report.expressions_checked,
        errors: lint_entries,
      },
      optimization,
      perceus: PerceusSection {
        verified: perceus_verified,
        error_count: perceus_error_count,
        functions_analyzed: stats.functions_analyzed,
        total_dups: stats.total_dups,
        total_drops: stats.total_drops,
        total_reuses: stats.total_reuses,
        scalar_elided_ops: stats.scalar_elided_ops,
        borrowed_params: stats.borrowed_params,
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
    self.portable_ready
  }

  /// Return a copy of the report with per-definition detail arrays cleared while
  /// preserving every aggregate readiness and blocker metric.
  fn summary_view(&self) -> Self {
    let mut compact = self.clone();
    compact.audit.dynamic_expressions.clear();
    compact.audit.opaque_expressions.clear();
    compact.audit.js_host_boundary_expressions.clear();
    compact.audit.findings.clear();
    compact.js_target.dynamic_expressions.clear();
    compact.js_target.opaque_expressions.clear();
    compact.js_target.unauthorized_js_host_boundary_expressions.clear();
    compact.js_target.wasm_import_expressions.clear();
    compact.js_target.findings.clear();
    compact.core_lint.errors.clear();
    compact.perceus.errors.clear();
    compact
  }
}

fn print_human(report: &TypedIrReport, revision: &str) {
  println!("# Typed Core IR & Perceus RC Analysis");
  println!();
  println!("- revision: {revision}");
  println!("- namespaces: {}", report.namespaces.join(", "));
  println!("- status: {}", report.status);
  println!("- portable ready: {}", report.portable_ready);
  println!("- js target ready: {}", report.js_target_ready);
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
  if !report.audit.findings.is_empty() {
    println!("- migration remedies:");
    for finding in &report.audit.findings {
      println!("  - {} [{}]: {}", finding.owner, finding.kind.as_str(), finding.remedy);
    }
  }
  println!();
  println!("## Typed Core JS Target Readiness");
  println!("- ready: {}", report.js_target.ready);
  println!("- audit clean: {}", report.js_target.audit_clean);
  println!("- findings: {}", report.js_target.findings_count);
  println!("- allowed js host boundaries: {}", report.js_target.allowed_js_host_boundary_count);
  println!("- blocking lint errors: {}", report.js_target.blocking_lint_error_count);
  if !report.js_target.dynamic_expressions.is_empty() {
    println!("- dynamic expressions:");
    for location in &report.js_target.dynamic_expressions {
      println!("  - {location}");
    }
  }
  if !report.js_target.opaque_expressions.is_empty() {
    println!("- opaque expressions:");
    for location in &report.js_target.opaque_expressions {
      println!("  - {location}");
    }
  }
  if !report.js_target.unauthorized_js_host_boundary_expressions.is_empty() {
    println!("- unauthorized js host boundary expressions:");
    for location in &report.js_target.unauthorized_js_host_boundary_expressions {
      println!("  - {location}");
    }
  }
  if !report.js_target.wasm_import_expressions.is_empty() {
    println!("- wasm import expressions:");
    for location in &report.js_target.wasm_import_expressions {
      println!("  - {location}");
    }
  }
  if !report.js_target.findings.is_empty() {
    println!("- js target remedies:");
    for finding in &report.js_target.findings {
      println!("  - {} [{}]: {}", finding.owner, finding.kind.as_str(), finding.remedy);
    }
  }
  println!();
  println!("## Core Lint Type Verification");
  println!("- verified: {}", report.core_lint.verified);
  println!("- error count: {}", report.core_lint.error_count);
  println!("- js host boundary count: {}", report.core_lint.js_host_boundary_count);
  println!("- blocking error count: {}", report.core_lint.blocking_error_count);
  println!("- definitions checked: {}", report.core_lint.definitions_checked);
  println!("- functions checked: {}", report.core_lint.functions_checked);
  println!("- expressions checked: {}", report.core_lint.expressions_checked);
  if !report.core_lint.errors.is_empty() {
    println!("- lint errors:");
    for error in &report.core_lint.errors {
      println!(
        "  - {}{} [{}]: {}",
        error.owner,
        calcit_core::typed_ir::format_location_suffix_with_origin(error.location.as_ref(), error.location_inherited),
        error.kind,
        error.message
      );
      println!("    remedy: {}", error.remedy);
    }
  }
  println!();
  println!("## Typed IR Optimization");
  println!("- folded constants: {}", report.optimization.folded_constants);
  println!("- eliminated branches: {}", report.optimization.eliminated_branches);
  println!("- eliminated pure lets: {}", report.optimization.eliminated_pure_lets);
  println!();
  println!("## Perceus RC & In-Place Reuse");
  println!("- verified: {}", report.perceus.verified);
  println!("- functions analyzed: {}", report.perceus.functions_analyzed);
  println!("- total dups: {}", report.perceus.total_dups);
  println!("- total drops: {}", report.perceus.total_drops);
  println!("- total reuses: {}", report.perceus.total_reuses);
  println!("- scalar elided ops: {}", report.perceus.scalar_elided_ops);
  println!("- borrowed params: {}", report.perceus.borrowed_params);
  if !report.perceus.errors.is_empty() {
    println!("- verification errors:");
    for error in &report.perceus.errors {
      println!("  - {}: {}", error.owner, error.message);
    }
  }
}

fn print_human_summary(report: &TypedIrReport, revision: &str) {
  println!("# Typed Core IR & Perceus RC Summary");
  println!();
  println!("- revision: {revision}");
  println!("- namespaces: {}", report.namespaces.join(", "));
  println!("- status: {}", report.status);
  println!(
    "- portable ready: {} ({}/{} definitions)",
    report.portable_ready, report.summary.portable_ready_definitions, report.summary.total_definitions
  );
  println!(
    "- js target ready: {} ({}/{} definitions)",
    report.js_target_ready, report.summary.js_target_ready_definitions, report.summary.total_definitions
  );
  println!();
  println!("## Blocker Counts");
  println!("- dynamic: {}", report.summary.blockers.dynamic);
  println!("- opaque: {}", report.summary.blockers.opaque);
  println!(
    "- js-ffi: {} (allowed: {}, unauthorized: {})",
    report.summary.blockers.js_ffi, report.js_target.allowed_js_host_boundary_count, report.summary.blockers.unauthorized_js_ffi
  );
  println!("- wasm-import: {}", report.summary.blockers.wasm_import);
  println!(
    "- core lint errors: {} (blocking: {}, js host boundary: {})",
    report.summary.blockers.core_lint_errors,
    report.summary.blockers.core_lint_blocking_errors,
    report.core_lint.js_host_boundary_count
  );
  println!("- perceus errors: {}", report.summary.blockers.perceus_errors);
  println!();
  println!("## Optimization & Perceus RC Reuse");
  println!(
    "- optimization: folded constants={}, eliminated branches={}, eliminated pure lets={}",
    report.optimization.folded_constants, report.optimization.eliminated_branches, report.optimization.eliminated_pure_lets
  );
  println!(
    "- perceus verified: {} (functions={}, dups={}, drops={}, reuses={}, scalar elided={}, borrowed params={})",
    report.perceus.verified,
    report.perceus.functions_analyzed,
    report.perceus.total_dups,
    report.perceus.total_drops,
    report.perceus.total_reuses,
    report.perceus.scalar_elided_ops,
    report.perceus.borrowed_params
  );
  if !report.portable_ready || !report.js_target_ready {
    println!();
    println!("- next: rerun without `--summary-only` (or scope with `--ns <namespace>`) for per-definition findings and remedies.");
  }
}

/// Developer troubleshooting view of a single definition compiled to optimized JS.
#[derive(Clone, Debug, Serialize)]
pub struct JsDefInspectionView {
  pub ns: String,
  pub def: String,
  pub js_ident: String,
  pub optimizations: Vec<String>,
  pub js_code: String,
}

/// Callback invoked when `--emit-js` is requested on `analyze typed-ir`.
pub type JsDefInspectorFn<'a> =
  dyn Fn(&calcit_core::typed_ir::TypedProgram, &str, &str) -> Result<JsDefInspectionView, Vec<String>> + 'a;

/// Lower selected namespaces through Typed Core IR, Core Lint, and Perceus RC
/// analysis, then print the audit and verification summary in human, EDN, or JSON format.
pub fn run(options: &TypedIrCommand, snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) -> Result<(), String> {
  run_with_js_inspector(options, snapshot, project_namespaces, None)
}

/// Lower selected namespaces through Typed Core IR with an optional JS codegen inspector
/// callback for `--emit-js` troubleshooting output.
pub fn run_with_js_inspector(
  options: &TypedIrCommand,
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  js_inspector: Option<&JsDefInspectorFn<'_>>,
) -> Result<(), String> {
  let output_format = StructuredOutputFormat::parse(&options.format, "analyze typed-ir")?;
  let _output_guard = crate::ProgramOutputGuard::new(output_format != StructuredOutputFormat::Human, false);

  let scoped_def: Option<(String, String)> = if let Some(raw_def) = &options.def {
    let (ns_part, def_part) = if let Some((n, d)) = raw_def.split_once('/') {
      if let Some(opt_ns) = &options.ns
        && opt_ns != n
      {
        return Err(format!("Conflicting `--ns {opt_ns}` and `--def {raw_def}`."));
      }
      (n.to_owned(), d.to_owned())
    } else if let Some(opt_ns) = &options.ns {
      (opt_ns.clone(), raw_def.clone())
    } else {
      return Err("`--def <name>` without namespace requires `--ns <namespace>` (or pass `--def <ns>/<def>`).".to_owned());
    };
    let Some(file) = snapshot.files.get(&ns_part) else {
      return Err(format!("Namespace `{ns_part}` not found in snapshot."));
    };
    if !file.defs.contains_key(&def_part) {
      return Err(format!("Definition `{ns_part}/{def_part}` not found in snapshot."));
    }
    Some((ns_part, def_part))
  } else {
    None
  };

  let target_namespaces: BTreeSet<String> = if let Some((ns, _)) = &scoped_def {
    BTreeSet::from([ns.clone()])
  } else if let Some(ns) = &options.ns {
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

  let target_ns_set: HashSet<String> = target_namespaces.iter().cloned().collect();
  let mut audit = TypedIrAudit::default();
  let mut js_audit = TypedIrAudit::default();
  let mut wasm_import_expressions = Vec::new();
  let mut lint_report = CoreLintReport::default();
  let mut lint_errors = Vec::new();
  let mut js_lint_errors = Vec::new();
  let mut opt_stats = TypedIrOptStats::default();
  let mut perceus_stats = PerceusStats::default();
  let mut perceus_errors: Vec<calcit_core::perceus_rc::PerceusVerifyError> = Vec::new();
  let mut seen_defs: BTreeSet<(String, String)> = BTreeSet::new();
  let mut js_inspections: Vec<JsDefInspectionView> = Vec::new();
  let mut js_inspection_errors: Vec<String> = Vec::new();

  let extend_unique = |dst: &mut Vec<String>, src: Vec<String>| {
    for item in src {
      if !dst.contains(&item) {
        dst.push(item);
      }
    }
  };
  let extend_unique_lint = |dst: &mut Vec<CoreLintError>, src: Vec<CoreLintError>| {
    for err in src {
      if !dst
        .iter()
        .any(|e| e.owner == err.owner && e.kind == err.kind && e.message == err.message && e.location == err.location)
      {
        dst.push(err);
      }
    }
  };

  crate::strict_check::for_each_typed_ir_entry_context(snapshot, project_namespaces, &target_namespaces, |entry_defs| {
    let compiled = program::clone_compiled_program_snapshot()?;
    let mut typed_program = lower_compiled_program(&compiled, Some(&target_ns_set))?;
    if options.emit_js {
      let Some(inspect_fn) = js_inspector else {
        return Err("`--emit-js` requires the JS codegen inspector backend.".to_owned());
      };
      let targets_to_inspect: Vec<(String, String)> = if let Some((ref ns, ref def_name)) = scoped_def {
        vec![(ns.clone(), def_name.clone())]
      } else {
        typed_program
          .modules
          .iter()
          .flat_map(|(ns, m)| m.defs.keys().map(move |d| (ns.to_string(), d.to_string())))
          .collect()
      };
      for (ins_ns, ins_def) in targets_to_inspect {
        if js_inspections.iter().any(|x| x.ns == ins_ns && x.def == ins_def) {
          continue;
        }
        match inspect_fn(&typed_program, &ins_ns, &ins_def) {
          Ok(insp) => js_inspections.push(insp),
          Err(errs) => {
            for e in errs {
              if !js_inspection_errors.contains(&e) {
                js_inspection_errors.push(e);
              }
            }
          }
        }
      }
    }
    // Run Core Lint before pruning already-visited cross-entry dependencies so shared
    // definitions, structs, enums, and traits stay resolvable in `CoreLintEnv`.
    let (_, full_lint_errors) = lint_typed_program(&typed_program);
    let (_, full_js_lint_errors) = lint_typed_program_for_js(&typed_program);
    let entry_lint_errors: Vec<CoreLintError> = full_lint_errors
      .into_iter()
      .filter(|err| lint_owner_in_entry_defs(&err.owner, entry_defs))
      .collect();
    let entry_js_lint_errors: Vec<CoreLintError> = full_js_lint_errors
      .into_iter()
      .filter(|err| lint_owner_in_entry_defs(&err.owner, entry_defs))
      .collect();

    typed_program.modules.retain(|ns, module| {
      module
        .defs
        .retain(|def_name, _| entry_defs.contains(&(ns.to_string(), def_name.to_string())));
      !module.defs.is_empty()
    });

    let entry_audit = audit_static_core_ir(&typed_program);
    let entry_js_audit = audit_typed_js_target_ir(&typed_program);
    let entry_wasm_imports = collect_wasm_import_definitions(&typed_program);
    let entry_opt_stats = optimize_typed_program(&mut typed_program);
    let (entry_lint_report, _) = lint_typed_program(&typed_program);
    let entry_perceus = lower_perceus_program(&typed_program);
    let entry_perceus_errors = match verify_perceus_program(&entry_perceus) {
      Ok(()) => Vec::new(),
      Err(errors) => errors,
    };

    // Accumulate stats once per unique definition while merging every entry's findings/errors.
    let mut new_def_count = 0usize;
    for (ns, module) in &typed_program.modules {
      for def_name in module.defs.keys() {
        if seen_defs.insert((ns.to_string(), def_name.to_string())) {
          new_def_count += 1;
        }
      }
    }
    audit.definitions += new_def_count;
    audit.expressions += entry_audit.expressions;
    extend_unique(&mut audit.dynamic_expressions, entry_audit.dynamic_expressions);
    extend_unique(&mut audit.opaque_expressions, entry_audit.opaque_expressions);
    extend_unique(&mut audit.js_host_boundary_expressions, entry_audit.js_host_boundary_expressions);

    js_audit.definitions += new_def_count;
    js_audit.expressions += entry_js_audit.expressions;
    extend_unique(&mut js_audit.dynamic_expressions, entry_js_audit.dynamic_expressions);
    extend_unique(&mut js_audit.opaque_expressions, entry_js_audit.opaque_expressions);
    extend_unique(
      &mut js_audit.js_host_boundary_expressions,
      entry_js_audit.js_host_boundary_expressions,
    );
    extend_unique(&mut wasm_import_expressions, entry_wasm_imports);

    lint_report.definitions_checked += new_def_count;
    lint_report.functions_checked += entry_lint_report.functions_checked;
    lint_report.expressions_checked += entry_lint_report.expressions_checked;
    extend_unique_lint(&mut lint_errors, entry_lint_errors);
    extend_unique_lint(&mut js_lint_errors, entry_js_lint_errors);

    opt_stats.merge(entry_opt_stats);

    perceus_stats.functions_analyzed += entry_perceus.stats.functions_analyzed;
    perceus_stats.total_dups += entry_perceus.stats.total_dups;
    perceus_stats.total_drops += entry_perceus.stats.total_drops;
    perceus_stats.total_reuses += entry_perceus.stats.total_reuses;
    perceus_stats.scalar_elided_ops += entry_perceus.stats.scalar_elided_ops;
    perceus_stats.borrowed_params += entry_perceus.stats.borrowed_params;
    for err in entry_perceus_errors {
      if !perceus_errors.iter().any(|e| e.owner == err.owner && e.message == err.message) {
        perceus_errors.push(err);
      }
    }
    Ok(())
  })?;

  let report = TypedIrReport::from_results(
    target_namespaces.into_iter().collect(),
    &seen_defs,
    audit,
    js_audit,
    wasm_import_expressions,
    lint_report,
    lint_errors,
    js_lint_errors,
    opt_stats,
    perceus_stats,
    perceus_errors,
  );

  match output_format {
    StructuredOutputFormat::Human => {
      if options.summary_only {
        print_human_summary(&report, &revision);
      } else {
        print_human(&report, &revision);
      }
      if options.emit_js {
        println!();
        println!("## Optimized JS Inspection");
        for insp in &js_inspections {
          let opts = if insp.optimizations.is_empty() {
            "none".to_owned()
          } else {
            insp.optimizations.join(", ")
          };
          println!();
          println!("### {}/{} (`{}`)", insp.ns, insp.def, insp.js_ident);
          println!("- optimizations: {opts}");
          println!("```js");
          println!("{}", insp.js_code);
          println!("```");
        }
        if !js_inspection_errors.is_empty() {
          println!("- js inspection errors:");
          for e in &js_inspection_errors {
            println!("  - {e}");
          }
        }
      }
    }
    StructuredOutputFormat::Edn | StructuredOutputFormat::Json => {
      let summary_report;
      let output_report = if options.summary_only {
        summary_report = report.summary_view();
        &summary_report
      } else {
        &report
      };
      let mut data_obj = serde_json::json!({
        "status": output_report.status,
        "portable_ready": output_report.portable_ready,
        "js_target_ready": output_report.js_target_ready,
        "filters": {
          "ns": options.ns,
          "def": options.def,
          "emit_js": options.emit_js,
          "strict": options.strict,
          "summary_only": options.summary_only,
        },
        "namespaces": output_report.namespaces,
        "summary": output_report.summary,
        "audit": output_report.audit,
        "js_target": output_report.js_target,
        "core_lint": output_report.core_lint,
        "optimization": output_report.optimization,
        "perceus": output_report.perceus,
      });
      if options.emit_js
        && let Some(map) = data_obj.as_object_mut()
      {
        map.insert("js_inspections".to_owned(), serde_json::json!(js_inspections));
        map.insert("js_inspection_errors".to_owned(), serde_json::json!(js_inspection_errors));
      }
      let envelope = serde_json::json!({
        "schema_version": TYPED_IR_AUDIT_SCHEMA_VERSION,
        "command": "analyze.typed-ir",
        "revision": revision,
        "data": data_obj,
        "diagnostics": [],
      });
      output_format.print_value(&envelope)?;
    }
  }

  if options.strict && !report.is_clean() {
    return Err(format!(
      "Typed Core IR strict audit failed: {} static-core finding(s), {} Core Lint error(s), {} Perceus verification error(s) (js_target_ready: {}).",
      report.audit.findings_count, report.core_lint.error_count, report.perceus.error_count, report.js_target_ready,
    ));
  }

  Ok(())
}

fn resolve_owner_def(owner: &str, defs: &BTreeSet<(String, String)>) -> Option<(String, String)> {
  let (ns, rest) = owner.split_once('/')?;
  let exact = (ns.to_owned(), rest.to_owned());
  if defs.contains(&exact) {
    return Some(exact);
  }
  let mut base = rest;
  while let Some(stripped) = base.strip_suffix("/<lambda>") {
    base = stripped;
    let candidate = (ns.to_owned(), base.to_owned());
    if defs.contains(&candidate) {
      return Some(candidate);
    }
  }
  let find_dotted_prefix = |candidate: &str| {
    defs
      .range((ns.to_owned(), String::new())..=(ns.to_owned(), candidate.to_owned()))
      .rev()
      .find(|(e_ns, e_def)| e_ns == ns && candidate.strip_prefix(e_def.as_str()).is_some_and(|suffix| suffix.starts_with('.')))
      .cloned()
  };
  if let Some(found) = find_dotted_prefix(base) {
    return Some(found);
  }
  let def_part = base.split('/').next().unwrap_or(base);
  let candidate = (ns.to_owned(), def_part.to_owned());
  if defs.contains(&candidate) {
    return Some(candidate);
  }
  find_dotted_prefix(def_part)
}

fn lint_owner_in_entry_defs(owner: &str, entry_defs: &BTreeSet<(String, String)>) -> bool {
  resolve_owner_def(owner, entry_defs).is_some()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn report_distinguishes_authorized_vs_unauthorized_js_boundaries_and_opaque_remedies() {
    let static_audit = TypedIrAudit {
      definitions: 3,
      expressions: 10,
      dynamic_expressions: vec![],
      opaque_expressions: vec!["demo.app/legacy-op".to_owned()],
      js_host_boundary_expressions: vec![
        "demo.app/adapter".to_owned(),
        "demo.app/unauth".to_owned(),
        "demo.app/MyImpl".to_owned(),
      ],
    };
    let js_audit = TypedIrAudit {
      definitions: 4,
      expressions: 12,
      dynamic_expressions: vec![],
      opaque_expressions: vec!["demo.app/legacy-op".to_owned()],
      js_host_boundary_expressions: vec!["demo.app/unauth".to_owned(), "demo.app/MyImpl".to_owned()],
    };
    let lint_report = CoreLintReport {
      definitions_checked: 4,
      functions_checked: 4,
      expressions_checked: 12,
    };
    let lint_errors = vec![
      CoreLintError {
        owner: "demo.app/legacy-op".to_owned(),
        kind: CoreLintErrorKind::OpaqueNode,
        message: "unlowered `Opaque` form in Typed Core IR".to_owned(),
        location: None,
        location_inherited: false,
      },
      CoreLintError {
        owner: "demo.app/adapter".to_owned(),
        kind: CoreLintErrorKind::JsHostBoundary,
        message: "js host boundary".to_owned(),
        location: None,
        location_inherited: false,
      },
      CoreLintError {
        owner: "demo.app/unauth".to_owned(),
        kind: CoreLintErrorKind::JsHostBoundary,
        message: "js host boundary".to_owned(),
        location: None,
        location_inherited: false,
      },
      CoreLintError {
        owner: "demo.app/MyImpl.render".to_owned(),
        kind: CoreLintErrorKind::JsHostBoundary,
        message: "js host boundary in impl method".to_owned(),
        location: None,
        location_inherited: false,
      },
    ];

    let js_lint_errors = vec![CoreLintError {
      owner: "demo.app/legacy-op".to_owned(),
      kind: CoreLintErrorKind::OpaqueNode,
      message: "unlowered `Opaque` form in Typed Core IR".to_owned(),
      location: None,
      location_inherited: false,
    }];

    let analyzed_defs: BTreeSet<(String, String)> = [
      ("demo.app", "legacy-op"),
      ("demo.app", "adapter"),
      ("demo.app", "unauth"),
      ("demo.app", "MyImpl"),
      ("demo.app", "host-fetch"),
      ("demo.app", "pure-fn"),
    ]
    .into_iter()
    .map(|(ns, def)| (ns.to_owned(), def.to_owned()))
    .collect();
    let static_audit = TypedIrAudit {
      definitions: analyzed_defs.len(),
      ..static_audit
    };

    let report = TypedIrReport::from_results(
      vec!["demo.app".to_owned()],
      &analyzed_defs,
      static_audit,
      js_audit,
      vec!["demo.app/host-fetch".to_owned()],
      lint_report,
      lint_errors,
      js_lint_errors,
      TypedIrOptStats::default(),
      PerceusStats {
        borrowed_params: 3,
        ..PerceusStats::default()
      },
      vec![],
    );

    assert_eq!(report.summary.total_definitions, 6);
    assert_eq!(report.summary.portable_ready_definitions, 2);
    assert_eq!(report.summary.js_target_ready_definitions, 2);
    assert_eq!(report.summary.blockers.dynamic, 0);
    assert_eq!(report.summary.blockers.opaque, 1);
    assert_eq!(report.summary.blockers.js_ffi, 3);
    assert_eq!(report.summary.blockers.unauthorized_js_ffi, 2);
    assert_eq!(report.summary.blockers.wasm_import, 1);
    assert_eq!(report.summary.blockers.core_lint_errors, 4);
    assert_eq!(report.summary.blockers.core_lint_blocking_errors, 3);
    assert_eq!(report.summary.blockers.perceus_errors, 0);

    let compact = report.summary_view();
    assert_eq!(compact.summary.total_definitions, 6);
    assert_eq!(compact.summary.portable_ready_definitions, 2);
    assert_eq!(compact.summary.js_target_ready_definitions, 2);
    assert!(compact.audit.dynamic_expressions.is_empty());
    assert!(compact.audit.opaque_expressions.is_empty());
    assert!(compact.audit.js_host_boundary_expressions.is_empty());
    assert!(compact.audit.findings.is_empty());
    assert!(compact.js_target.findings.is_empty());
    assert!(compact.js_target.wasm_import_expressions.is_empty());
    assert!(compact.core_lint.errors.is_empty());
    assert!(compact.perceus.errors.is_empty());
    assert_eq!(compact.core_lint.error_count, 4);
    assert_eq!(compact.perceus.borrowed_params, 3);

    assert_eq!(report.perceus.borrowed_params, 3);

    assert!(!report.portable_ready);
    assert!(!report.js_target_ready);
    assert_eq!(report.js_target.allowed_js_host_boundary_count, 1);
    assert_eq!(report.core_lint.js_host_boundary_count, 1);
    assert_eq!(report.core_lint.blocking_error_count, 3);
    assert!(
      report
        .js_target
        .findings
        .iter()
        .any(|f| f.owner == "demo.app/legacy-op" && f.kind == AuditFindingKind::Opaque && f.remedy.contains("defexternal"))
    );
    assert!(report.js_target.findings.iter().any(|f| {
      f.owner == "demo.app/unauth" && f.kind == AuditFindingKind::UnauthorizedJsHostBoundary && f.remedy.contains("(:features :js-ffi)")
    }));
    assert!(
      report
        .js_target
        .findings
        .iter()
        .any(|f| { f.owner == "demo.app/host-fetch" && f.kind == AuditFindingKind::WasmImport && f.remedy.contains("defwasm-import") })
    );
    let adapter_lint = report
      .core_lint
      .errors
      .iter()
      .find(|e| e.owner == "demo.app/adapter")
      .expect("adapter lint entry");
    assert!(adapter_lint.remedy.contains("calcit js"));
    let unauth_lint = report
      .core_lint
      .errors
      .iter()
      .find(|e| e.owner == "demo.app/unauth")
      .expect("unauth lint entry");
    assert!(unauth_lint.remedy.contains("(:features :js-ffi)"));
    let unauth_impl_lint = report
      .core_lint
      .errors
      .iter()
      .find(|e| e.owner == "demo.app/MyImpl.render")
      .expect("unauth impl method lint entry");
    assert!(unauth_impl_lint.remedy.contains("(:features :js-ffi)"));
  }

  #[test]
  fn lint_owner_matches_dotted_defimpl_storage_keys_and_lambdas() {
    let mut entry_defs = BTreeSet::new();
    entry_defs.insert(("demo".to_owned(), "Meter.Gauge".to_owned()));
    entry_defs.insert(("demo".to_owned(), "MyImpl".to_owned()));
    entry_defs.insert(("demo".to_owned(), "/".to_owned()));
    entry_defs.insert(("demo".to_owned(), "math/div".to_owned()));

    assert!(super::lint_owner_in_entry_defs("demo/Meter.Gauge", &entry_defs));
    assert!(super::lint_owner_in_entry_defs("demo/Meter.Gauge.reading", &entry_defs));
    assert!(super::lint_owner_in_entry_defs("demo/Meter.Gauge.reading/<lambda>", &entry_defs));
    assert!(super::lint_owner_in_entry_defs("demo/MyImpl.render", &entry_defs));
    assert!(super::lint_owner_in_entry_defs("demo//", &entry_defs));
    assert!(super::lint_owner_in_entry_defs("demo///<lambda>", &entry_defs));
    assert!(super::lint_owner_in_entry_defs("demo/math/div", &entry_defs));
    assert!(super::lint_owner_in_entry_defs("demo/math/div/<lambda>", &entry_defs));
    assert!(!super::lint_owner_in_entry_defs("demo/MeterOther.reading", &entry_defs));
    assert!(!super::lint_owner_in_entry_defs("other/Meter.Gauge.reading", &entry_defs));
    assert!(!super::lint_owner_in_entry_defs("other//", &entry_defs));
  }

  #[test]
  fn js_def_inspection_view_serializes_for_edn_and_json() {
    let view = super::JsDefInspectionView {
      ns: "demo.app".to_owned(),
      def: "sieve".to_owned(),
      js_ident: "sieve".to_owned(),
      optimizations: vec!["unboxed-typed-array".to_owned(), "counted-list-builder".to_owned()],
      js_code: "export function sieve(n) { const arr = new Uint8Array(n); return 0; }".to_owned(),
    };
    let val = serde_json::to_value(&view).expect("serialize JsDefInspectionView");
    assert_eq!(val["ns"], "demo.app");
    assert_eq!(val["def"], "sieve");
    assert_eq!(val["js_ident"], "sieve");
    assert_eq!(val["optimizations"][0], "unboxed-typed-array");
    assert!(val["js_code"].as_str().unwrap_or_default().contains("Uint8Array"));
  }
}
