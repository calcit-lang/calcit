use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::cli_args::{CheckTypesCommand, WeakTypesCommand};
use calcit_core::snapshot;

use super::entry_analysis::{collect_type_coverage_rows, count_typed_params};
use super::ffi_boundary::{FfiBoundaryEvidence, collect_ffi_boundary_evidence};
use super::hygiene::{HygieneReport, collect_hygiene_report};
use super::weak_types::{collect_schema_candidates, collect_structural_candidates, collect_weak_type_rows, weak_type_suggestion};
use super::{DefKind, StructuralCandidates, TypeCoverageRow, WeakTypeIntent, WeakTypeKind, WeakTypeRow, analysis_revision};
use crate::cli_handlers::fix::schema_synthesis::SchemaEvidenceCandidate;

struct WeakTypeReportEvidence {
  ffi_boundaries: Vec<FfiBoundaryEvidence>,
  schema_candidates: Vec<SchemaEvidenceCandidate>,
  structural_candidates: StructuralCandidates,
  hygiene: HygieneReport,
}

impl WeakTypeReportEvidence {
  fn collect(options: &WeakTypesCommand, snapshot: &snapshot::Snapshot) -> Result<Self, String> {
    let ffi_boundaries = if options.ffi_evidence {
      collect_ffi_boundary_evidence(options, snapshot)?
    } else {
      Vec::new()
    };
    let schema_candidates = collect_schema_candidates(options, snapshot)?;
    let structural_candidates = collect_structural_candidates(options, snapshot)?;
    let hygiene = collect_hygiene_report(options, snapshot)?;
    Ok(Self {
      ffi_boundaries,
      schema_candidates,
      structural_candidates,
      hygiene,
    })
  }
}

#[derive(Default)]
struct WeakTypeDebtCounts {
  unresolved_dynamic: usize,
  unresolved_type_slots: usize,
  nil_debt: usize,
  unsafe_coercions: usize,
}

impl WeakTypeDebtCounts {
  fn from_rows(rows: &[WeakTypeRow]) -> Self {
    let mut counts = Self::default();
    for occurrence in rows.iter().flat_map(|row| row.occurrences.iter()) {
      if occurrence.intent == WeakTypeIntent::Unresolved
        && matches!(occurrence.kind, WeakTypeKind::SchemaDynamic | WeakTypeKind::CodeDynamic)
      {
        counts.unresolved_dynamic += 1;
      }
      if occurrence.intent == WeakTypeIntent::Unresolved && occurrence.kind == WeakTypeKind::UnresolvedTypeSlot {
        counts.unresolved_type_slots += 1;
      }
      if occurrence.kind == WeakTypeKind::CodeNil
        && matches!(occurrence.intent, WeakTypeIntent::Unresolved | WeakTypeIntent::DeclaredUnit)
      {
        counts.nil_debt += 1;
      }
      if occurrence.kind == WeakTypeKind::UnsafeCoerce {
        counts.unsafe_coercions += 1;
      }
    }
    counts
  }
}

struct CheckTypesSummary {
  levels: BTreeMap<&'static str, usize>,
  kinds: BTreeMap<&'static str, usize>,
  namespaces: usize,
  polymorphic_defs: usize,
  bounded_polymorphic_defs: usize,
  coverage_gaps: usize,
}

impl CheckTypesSummary {
  fn from_rows(rows: &[TypeCoverageRow]) -> Self {
    let mut levels = BTreeMap::<&'static str, usize>::new();
    let mut kinds = BTreeMap::<&'static str, usize>::new();
    let mut namespaces = BTreeSet::<&str>::new();
    let mut polymorphic_defs = 0usize;
    let mut bounded_polymorphic_defs = 0usize;
    for row in rows {
      *levels.entry(row.level.as_str()).or_insert(0) += 1;
      *kinds.entry(row.kind.as_str()).or_insert(0) += 1;
      namespaces.insert(row.ns.as_str());
      if !row.generics.is_empty() {
        polymorphic_defs += 1;
        if !row.where_bounds.is_empty() {
          bounded_polymorphic_defs += 1;
        }
      }
    }
    for level in ["none", "partial", "full"] {
      levels.entry(level).or_insert(0);
    }
    for kind in ["fn", "macro", "proc", "syntax", "data", "other"] {
      kinds.entry(kind).or_insert(0);
    }
    let coverage_gaps = levels.get("partial").copied().unwrap_or(0) + levels.get("none").copied().unwrap_or(0);
    Self {
      levels,
      kinds,
      namespaces: namespaces.len(),
      polymorphic_defs,
      bounded_polymorphic_defs,
      coverage_gaps,
    }
  }
}

pub fn run_weak_types_report(options: &WeakTypesCommand, snapshot: &snapshot::Snapshot, out: &mut String) -> Result<(), String> {
  let rows = collect_weak_type_rows(options, snapshot)?;
  run_weak_types_report_with_rows(options, snapshot, &rows, out)
}

pub(crate) fn run_weak_types_report_with_rows(
  options: &WeakTypesCommand,
  snapshot: &snapshot::Snapshot,
  rows: &[WeakTypeRow],
  out: &mut String,
) -> Result<(), String> {
  let WeakTypeReportEvidence {
    ffi_boundaries,
    schema_candidates,
    structural_candidates,
    hygiene,
  } = WeakTypeReportEvidence::collect(options, snapshot)?;

  if rows.is_empty()
    && ffi_boundaries.is_empty()
    && schema_candidates.is_empty()
    && structural_candidates.map_shapes.is_empty()
    && structural_candidates.dispatch.is_empty()
    && hygiene.summary.total == 0
  {
    let _ = writeln!(out, "No weak type usage found in selected namespace scope.");
    return Ok(());
  }

  let mut kind_count: BTreeMap<&'static str, usize> = BTreeMap::new();
  let mut intent_count: BTreeMap<&'static str, usize> = BTreeMap::new();
  let mut detail_count: BTreeMap<&'static str, BTreeMap<String, usize>> = BTreeMap::new();
  let mut ns_set: BTreeSet<&str> = BTreeSet::new();
  let mut def_count = 0usize;

  for row in rows {
    def_count += 1;
    ns_set.insert(row.ns.as_str());
    for occurrence in &row.occurrences {
      *kind_count.entry(occurrence.kind.as_str()).or_insert(0) += 1;
      *intent_count.entry(occurrence.intent.as_str()).or_insert(0) += 1;
      if options.summary_only {
        continue;
      }
      *detail_count
        .entry(occurrence.kind.as_str())
        .or_default()
        .entry(occurrence.detail.clone())
        .or_insert(0) += 1;
    }
  }

  let _ = writeln!(out, "Weak type usage check");
  let _ = writeln!(out, "- namespaces: {}", ns_set.len());
  let _ = writeln!(out, "- defs with hits: {def_count}");
  if let Some(raw) = &options.only {
    let _ = writeln!(out, "- only: {raw}");
  }
  if let Some(raw) = &options.intent {
    let _ = writeln!(out, "- intent-filter: {raw}");
  }
  let _ = writeln!(
    out,
    "- hits: schema-dynamic={} schema-open={} unresolved-type-slot={} code-dynamic={} code-nil={} unsafe-coerce={}",
    kind_count.get("schema-dynamic").copied().unwrap_or(0),
    kind_count.get("schema-open").copied().unwrap_or(0),
    kind_count.get("unresolved-type-slot").copied().unwrap_or(0),
    kind_count.get("code-dynamic").copied().unwrap_or(0),
    kind_count.get("code-nil").copied().unwrap_or(0),
    kind_count.get("unsafe-coerce").copied().unwrap_or(0)
  );
  // Opt-in kind: printed only when it has hits, so the default line is unchanged.
  if let Some(count) = kind_count.get("data-dynamic") {
    let _ = writeln!(out, "- data-dynamic hits: {count}");
  }
  let _ = writeln!(
    out,
    "- intents: unresolved={} intentional-js-ffi={} js-ffi-non-host={} intentional-macro-syntax={} intentional-type-slot-dynamic={} intentional-decode={} intentional-open={} explicit-unsafe={} declared-unit={}",
    intent_count.get("unresolved").copied().unwrap_or(0),
    intent_count.get("intentional-js-ffi").copied().unwrap_or(0),
    intent_count.get("js-ffi-non-host").copied().unwrap_or(0),
    intent_count.get("intentional-macro-syntax").copied().unwrap_or(0),
    intent_count.get("intentional-type-slot-dynamic").copied().unwrap_or(0),
    intent_count.get("intentional-decode").copied().unwrap_or(0),
    intent_count.get("intentional-open").copied().unwrap_or(0),
    intent_count.get("explicit-unsafe").copied().unwrap_or(0),
    intent_count.get("declared-unit").copied().unwrap_or(0)
  );
  let _ = writeln!(
    out,
    "- hygiene: deprecated-try={} unsafe-unwrap={} runtime-type-predicate={} untyped-js-access={} total={}",
    hygiene.summary.deprecated_try,
    hygiene.summary.unsafe_unwrap,
    hygiene.summary.runtime_type_predicate,
    hygiene.summary.untyped_js_access,
    hygiene.summary.total,
  );
  if options.ffi_evidence {
    let mut classifications = BTreeMap::<&str, usize>::new();
    for boundary in &ffi_boundaries {
      *classifications.entry(boundary.classification.as_str()).or_insert(0) += 1;
    }
    let _ = writeln!(out, "- FFI boundaries: {}", ffi_boundaries.len());
    let _ = writeln!(
      out,
      "- FFI classifications: {}",
      classifications
        .iter()
        .map(|(name, count)| format!("{name}={count}"))
        .collect::<Vec<_>>()
        .join(" ")
    );
  }
  if options.schema_evidence {
    let _ = writeln!(out, "- schema candidates: {}", schema_candidates.len());
    let _ = writeln!(out, "- repeated map-shape candidates: {}", structural_candidates.map_shapes.len());
    let _ = writeln!(out, "- dispatch candidates: {}", structural_candidates.dispatch.len());
  }
  let debt = WeakTypeDebtCounts::from_rows(rows);
  if debt.unresolved_dynamic > 0 {
    let _ = writeln!(
      out,
      "- agent-note: {} unresolved dynamic slot(s) can erase generic relations, callback checks, and compile-time method specialization.",
      debt.unresolved_dynamic
    );
    let _ = writeln!(
      out,
      "- next: rerun without `--summary-only`; prefer concrete types, `:generics` type variables, or trait `:where` bounds before retaining a documented dynamic boundary."
    );
  }
  if debt.unresolved_type_slots > 0 {
    let _ = writeln!(
      out,
      "- agent-note: {} type slot(s) are not bound for the selected entry and currently behave like Dynamic.",
      debt.unresolved_type_slots
    );
    let _ = writeln!(
      out,
      "- next: bind each slot with `calcit config set-type-slot` to a named type; a `Dynamic` binding does not count as bound."
    );
  }
  if debt.nil_debt > 0 {
    let _ = writeln!(
      out,
      "- agent-note: {} nil occurrence(s) are unresolved, or violate Unit returns.",
      debt.nil_debt
    );
    let _ = writeln!(
      out,
      "- next: filter `--only code-nil --intent unresolved,declared-unit`; use `&unit` for no-value returns, then prefer Option/Result for application absence or failure."
    );
  }
  if debt.unsafe_coercions > 0 {
    let _ = writeln!(
      out,
      "- agent-note: {} explicit unsafe coercion(s) bypass static compatibility and need a documented runtime contract.",
      debt.unsafe_coercions
    );
    let _ = writeln!(
      out,
      "- next: rerun with `--only unsafe-coerce`; keep each assertion in a minimal adapter and add positive and negative boundary-contract tests."
    );
  }
  if options.summary_only {
    return Ok(());
  }
  if options.schema_evidence && !schema_candidates.is_empty() {
    let _ = writeln!(out, "\n## Schema candidate evidence");
    let _ = writeln!(
      out,
      "\nCompiler and usage evidence only: every candidate remains review-required until explicitly selected."
    );
    for candidate in &schema_candidates {
      let _ = writeln!(out, "\n### `{}`", candidate.definition);
      let _ = writeln!(out, "\n- diagnostic code: `{}`", candidate.diagnostic_code);
      let _ = writeln!(out, "- confidence: `{}`", candidate.confidence);
      let _ = writeln!(out, "- unresolved slots: `{}`", candidate.unresolved_slots.join(", "));
      let _ = writeln!(out, "- affected usages: `{}`", candidate.affected_usages.join(", "));
      let _ = writeln!(out, "- contract status: `{}`", candidate.contract_status);
    }
  }
  if options.schema_evidence && (!structural_candidates.map_shapes.is_empty() || !structural_candidates.dispatch.is_empty()) {
    let _ = writeln!(out, "\n## Structural candidate evidence");
    for candidate in &structural_candidates.map_shapes {
      let _ = writeln!(
        out,
        "\n- map shape `{}` confidence=`{}` fields=`{}` evidence=`{}`",
        candidate.suggested_name,
        candidate.confidence,
        candidate
          .fields
          .iter()
          .map(|field| field.name.as_str())
          .collect::<Vec<_>>()
          .join(","),
        candidate.evidence_paths.join(", ")
      );
    }
    for candidate in &structural_candidates.dispatch {
      let _ = writeln!(
        out,
        "\n- dispatch `{}` confidence=`{}` variants=`{}` evidence=`{}`",
        candidate.suggested_name,
        candidate.confidence,
        candidate.variants.join(","),
        candidate.evidence_paths.join(", ")
      );
    }
  }
  if options.ffi_evidence && !ffi_boundaries.is_empty() {
    let _ = writeln!(out, "\n## FFI boundary evidence");
    let _ = writeln!(
      out,
      "\nStatic migration evidence only: every candidate remains review-required and does not assert runtime trust."
    );
    for boundary in &ffi_boundaries {
      let _ = writeln!(out, "\n### `{}`", boundary.definition);
      let _ = writeln!(out, "\n- diagnostic code: `{}`", boundary.diagnostic_code);
      let _ = writeln!(out, "- classification: `{}`", boundary.classification);
      let _ = writeln!(out, "- target: `{}`", boundary.target);
      let _ = writeln!(out, "- js-ffi feature: `{}`", boundary.js_ffi_feature);
      let _ = writeln!(out, "- callers: `{}`", boundary.callers.join(", "));
      for operation in &boundary.operations {
        let _ = writeln!(
          out,
          "  - `{}` classification=`{}` source=`{}` member=`{}` path=`{}` nullable=`{}`",
          operation.kind,
          operation.classification,
          operation.source,
          operation.member.as_deref().unwrap_or("-"),
          operation.path,
          operation.nullable_evidence
        );
      }
      for helper in &boundary.helper_candidates {
        let _ = writeln!(
          out,
          "  - helper candidate: `{}` origin=`{}` compatibility=`{}`",
          helper.definition, helper.origin, helper.compatibility
        );
      }
      for candidate in &boundary.trait_candidates {
        let _ = writeln!(
          out,
          "  - trait manifest: `{}` receiver=`{}` fields=`{}` methods=`{}` status=`{}`",
          candidate.suggested_name,
          candidate.receiver,
          candidate.fields.join(","),
          candidate.methods.join(","),
          candidate.contract_status
        );
        if !candidate.defexternal_skeleton.is_empty() {
          let _ = writeln!(out, "    defexternal skeleton:");
          for line in candidate.defexternal_skeleton.lines() {
            let _ = writeln!(out, "      {line}");
          }
        }
      }
      for candidate in &boundary.adapter_candidates {
        let _ = writeln!(
          out,
          "  - adapter manifest: `{}` source=`{}` status=`{}`",
          candidate.suggested_definition, candidate.source, candidate.contract_status
        );
      }
    }
  }
  if !rows.is_empty() {
    let _ = writeln!(out, "\n## Weak type details\n");
    let _ = writeln!(out, "- detail:");
    for kind in [
      "schema-dynamic",
      "schema-open",
      "unresolved-type-slot",
      "code-dynamic",
      "code-nil",
      "unsafe-coerce",
      "data-dynamic",
    ] {
      if matches!(kind, "data-dynamic" | "schema-open") && !detail_count.contains_key(kind) {
        continue;
      }
      let _ = writeln!(out, "  - {kind}");
      if let Some(items) = detail_count.get(kind) {
        for (detail, count) in items {
          let _ = writeln!(out, "    - {detail}={count}");
        }
      }
    }
    let _ = writeln!(out,);
  }

  if !rows.is_empty() {
    let _ = writeln!(out, "## Weak type occurrences\n");
  }
  let mut current_ns: Option<&str> = None;
  for row in rows {
    if current_ns != Some(row.ns.as_str()) {
      let _ = writeln!(out, "namespace: {}", row.ns);
      current_ns = Some(row.ns.as_str());
    }

    let _ = writeln!(out, "- def: {}", row.def);
    for occurrence in &row.occurrences {
      let _ = writeln!(
        out,
        "  - {} [{}] ({}) @ {}",
        occurrence.kind.as_str(),
        occurrence.intent.as_str(),
        occurrence.detail,
        occurrence.path
      );
      if let Some(evidence) = &occurrence.unsafe_evidence {
        let _ = writeln!(
          out,
          "    evidence: source-form={} target={} js-ffi-feature={} raw-adapter-namespace={}",
          evidence.source_form, evidence.target_schema, evidence.js_ffi_feature, evidence.raw_adapter_namespace
        );
      }
      let _ = writeln!(out, "    fix: {}", weak_type_suggestion(occurrence));
    }
    let _ = writeln!(out,);
  }

  if !hygiene.findings.is_empty() {
    let _ = writeln!(out, "## Hygiene findings\n");
    let mut current_ns: Option<&str> = None;
    let mut current_def: Option<&str> = None;
    for finding in &hygiene.findings {
      if current_ns != Some(finding.ns.as_str()) {
        if current_ns.is_some() {
          let _ = writeln!(out);
        }
        let _ = writeln!(out, "namespace: {}", finding.ns);
        current_ns = Some(finding.ns.as_str());
        current_def = None;
      }
      if current_def != Some(finding.def.as_str()) {
        let _ = writeln!(out, "- def: {}", finding.def);
        current_def = Some(finding.def.as_str());
      }
      let _ = writeln!(out, "  - {} ({}) @ {}", finding.category.as_str(), finding.symbol, finding.path);
      let _ = writeln!(out, "    fix: {}", finding.suggestion);
    }
    let _ = writeln!(out);
  }

  Ok(())
}

pub fn run_check_types_report(options: &CheckTypesCommand, snapshot: &snapshot::Snapshot, out: &mut String) -> Result<(), String> {
  let rows = collect_type_coverage_rows(options, snapshot)?;
  run_check_types_report_with_rows(options, &rows, out)
}

pub(crate) fn run_check_types_report_with_rows(
  options: &CheckTypesCommand,
  rows: &[TypeCoverageRow],
  out: &mut String,
) -> Result<(), String> {
  if rows.is_empty() {
    let _ = writeln!(out, "No definitions found in selected namespace scope.");
    return Ok(());
  }

  let summary = CheckTypesSummary::from_rows(rows);

  let _ = writeln!(out, "Type coverage check");
  let _ = writeln!(out, "- namespaces: {}", summary.namespaces);
  let _ = writeln!(out, "- defs: {}", rows.len());
  if let Some(raw) = &options.only {
    let _ = writeln!(out, "- only: {raw}");
  }
  let _ = writeln!(
    out,
    "- levels: full={} partial={} none={}",
    summary.levels.get("full").copied().unwrap_or(0),
    summary.levels.get("partial").copied().unwrap_or(0),
    summary.levels.get("none").copied().unwrap_or(0)
  );
  let _ = writeln!(
    out,
    "- kinds: fn={} macro={} proc={} syntax={} data={} other={}",
    summary.kinds.get("fn").copied().unwrap_or(0),
    summary.kinds.get("macro").copied().unwrap_or(0),
    summary.kinds.get("proc").copied().unwrap_or(0),
    summary.kinds.get("syntax").copied().unwrap_or(0),
    summary.kinds.get("data").copied().unwrap_or(0),
    summary.kinds.get("other").copied().unwrap_or(0)
  );
  let _ = writeln!(
    out,
    "- polymorphism: generic={} trait-bounded={}",
    summary.polymorphic_defs, summary.bounded_polymorphic_defs
  );
  if summary.coverage_gaps > 0 {
    let _ = writeln!(
      out,
      "- agent-note: {} definition(s) lack full static coverage; unresolved dynamic slots can hide parametric relationships and force runtime method dispatch.",
      summary.coverage_gaps
    );
    let _ = writeln!(
      out,
      "- next: `calcit analyze weak-types --only schema-dynamic,unresolved-type-slot,code-dynamic --intent unresolved --summary-only`, then scope the reported namespaces and rerun without `--summary-only`."
    );
  }
  if options.summary_only {
    return Ok(());
  }
  let _ = writeln!(out,);

  let mut current_ns: Option<&str> = None;

  for row in rows {
    let typed_params = count_typed_params(&row.params, &row.param_annotations);
    let total_params = row.params.len();

    if current_ns != Some(row.ns.as_str()) {
      let _ = writeln!(out, "namespace: {}", row.ns);
      current_ns = Some(row.ns.as_str());
    }

    let _ = writeln!(out, "- def: {}", row.def);
    let _ = writeln!(out, "  kind: {}", row.kind.as_str());
    let _ = writeln!(out, "  coverage: {}", row.level.as_str());
    if !row.generics.is_empty() {
      let _ = writeln!(out, "  generics: {}", row.generics.join(", "));
    }
    if !row.where_bounds.is_empty() {
      let _ = writeln!(out, "  where:");
      for bound in &row.where_bounds {
        let _ = writeln!(out, "    - {bound}");
      }
    }

    match row.kind {
      DefKind::Data => {
        let _ = writeln!(
          out,
          "  data-type: {}",
          row.data_type.clone().unwrap_or_else(|| "unknown".to_string())
        );
      }
      DefKind::Fn => {
        if row.return_type_hints.is_empty() {
          let _ = writeln!(out, "  return: (no hint)");
        } else {
          let _ = writeln!(out, "  return:");
          for item in &row.return_type_hints {
            let _ = writeln!(out, "    - {item}");
          }
        }

        let _ = writeln!(out, "  params ({typed_params}/{total_params}):");
        if total_params == 0 {
          let _ = writeln!(out, "    - (no params)");
        } else {
          for name in &row.params {
            match row.param_annotations.get(name) {
              Some(types) if !types.is_empty() => {
                let _ = writeln!(out, "    - {} => {}", name, types.join(" | "));
              }
              _ => {
                let _ = writeln!(out, "    - {name} => (no assert-type)");
              }
            }
          }
        }
      }
      DefKind::Macro => {
        let _ = writeln!(out, "  params ({typed_params}/{total_params}):");
        if total_params == 0 {
          let _ = writeln!(out, "    - (no params)");
        } else {
          for name in &row.params {
            match row.param_annotations.get(name) {
              Some(types) if !types.is_empty() => {
                let _ = writeln!(out, "    - {} => {}", name, types.join(" | "));
              }
              _ => {
                let _ = writeln!(out, "    - {name} => (no assert-type)");
              }
            }
          }
        }
      }
      DefKind::Proc => {
        if row.return_type_hints.is_empty() {
          let _ = writeln!(out, "  return: (no hint)");
        } else {
          let _ = writeln!(out, "  return:");
          for item in &row.return_type_hints {
            let _ = writeln!(out, "    - {item}");
          }
        }

        let _ = writeln!(out, "  params ({typed_params}/{total_params}):");
        if total_params == 0 {
          let _ = writeln!(out, "    - (no params)");
        } else {
          for name in &row.params {
            match row.param_annotations.get(name) {
              Some(types) if !types.is_empty() => {
                let _ = writeln!(out, "    - {} => {}", name, types.join(" | "));
              }
              _ => {
                let _ = writeln!(out, "    - {name} => (no assert-type)");
              }
            }
          }
        }
      }
      DefKind::Syntax => {
        if row.return_type_hints.is_empty() {
          let _ = writeln!(out, "  return: (no hint)");
        } else {
          let _ = writeln!(out, "  return:");
          for item in &row.return_type_hints {
            let _ = writeln!(out, "    - {item}");
          }
        }

        let _ = writeln!(out, "  params ({typed_params}/{total_params}):");
        if total_params == 0 {
          let _ = writeln!(out, "    - (no params)");
        } else {
          for name in &row.params {
            match row.param_annotations.get(name) {
              Some(types) if !types.is_empty() => {
                let _ = writeln!(out, "    - {} => {}", name, types.join(" | "));
              }
              _ => {
                let _ = writeln!(out, "    - {name} => (no assert-type)");
              }
            }
          }
        }
      }
      DefKind::Other => {
        let _ = writeln!(out, "  details: no type pattern recognized");
      }
    }

    if !row.schema_issues.is_empty() {
      let _ = writeln!(out, "  schema-issues:");
      for issue in &row.schema_issues {
        let _ = writeln!(out, "    - {issue}");
      }
    }

    let _ = writeln!(out,);
  }

  Ok(())
}

pub fn format_check_types_json(options: &CheckTypesCommand, snapshot: &snapshot::Snapshot) -> Result<String, String> {
  let rows = collect_type_coverage_rows(options, snapshot)?;
  format_check_types_json_with_rows(options, snapshot, &rows)
}

pub fn format_check_types_json_with_rows(
  options: &CheckTypesCommand,
  snapshot: &snapshot::Snapshot,
  rows: &[TypeCoverageRow],
) -> Result<String, String> {
  let summary = CheckTypesSummary::from_rows(rows);

  let definitions = rows
    .iter()
    .filter(|_| !options.summary_only)
    .map(|row| {
      let parameters = row
        .params
        .iter()
        .map(|name| {
          serde_json::json!({
            "name": name,
            "types": row.param_annotations.get(name).cloned().unwrap_or_default(),
          })
        })
        .collect::<Vec<_>>();
      serde_json::json!({
        "id": format!("{}/{}", row.ns, row.def),
        "namespace": row.ns,
        "name": row.def,
        "kind": row.kind.as_str(),
        "coverage": row.level.as_str(),
        "parameters": parameters,
        "return_types": row.return_type_hints,
        "generics": row.generics,
        "where_bounds": row.where_bounds,
        "data_type": row.data_type,
        "schema_issues": row.schema_issues,
      })
    })
    .collect::<Vec<_>>();
  let mut diagnostics = vec![];
  if summary.coverage_gaps > 0 {
    diagnostics.push(serde_json::json!({
      "code": "W_TYPE_COVERAGE_GAPS",
      "phase": "analysis",
      "severity": "warning",
      "message": format!("{} definition(s) lack full static coverage; unresolved dynamic slots can hide generic relations and force runtime method dispatch.", summary.coverage_gaps),
      "suggestion": "Run `calcit analyze weak-types --only schema-dynamic,unresolved-type-slot,code-dynamic --intent unresolved --format json`; bind required type slots, then prefer concrete types, declared type variables, or trait `:where` bounds.",
    }));
  }
  let ids = rows.iter().map(|row| (row.ns.clone(), row.def.clone())).collect::<Vec<_>>();
  let envelope = serde_json::json!({
    "schema_version": 2,
    "command": "analyze.check-types",
    "revision": analysis_revision(snapshot, &ids)?,
    "data": {
      "filters": {
        "namespace": options.ns,
        "namespace_prefix": options.ns_prefix,
        "only": options.only,
        "include_dependencies": options.deps,
        "summary_only": options.summary_only,
        "incremental": options.incremental,
      },
      "summary": {
        "namespaces": summary.namespaces,
        "definitions": rows.len(),
        "levels": summary.levels,
        "kinds": summary.kinds,
        "polymorphism": {
          "generic_definitions": summary.polymorphic_defs,
          "trait_bounded_definitions": summary.bounded_polymorphic_defs,
        },
      },
      "definitions": definitions,
    },
    "diagnostics": diagnostics,
  });
  serde_json::to_string_pretty(&envelope).map_err(|error| format!("Failed to encode type coverage JSON: {error}"))
}

pub fn format_weak_types_json(options: &WeakTypesCommand, snapshot: &snapshot::Snapshot) -> Result<String, String> {
  let rows = collect_weak_type_rows(options, snapshot)?;
  format_weak_types_json_with_rows(options, snapshot, &rows)
}

pub fn format_weak_types_json_with_rows(
  options: &WeakTypesCommand,
  snapshot: &snapshot::Snapshot,
  rows: &[WeakTypeRow],
) -> Result<String, String> {
  let WeakTypeReportEvidence {
    ffi_boundaries,
    schema_candidates,
    structural_candidates,
    hygiene,
  } = WeakTypeReportEvidence::collect(options, snapshot)?;
  let mut kinds = BTreeMap::<&str, usize>::new();
  let mut intents = BTreeMap::<&str, usize>::new();
  let mut namespaces = BTreeSet::<&str>::new();
  for row in rows {
    namespaces.insert(row.ns.as_str());
    for occurrence in &row.occurrences {
      *kinds.entry(occurrence.kind.as_str()).or_insert(0) += 1;
      *intents.entry(occurrence.intent.as_str()).or_insert(0) += 1;
    }
  }
  for kind in [
    "schema-dynamic",
    "schema-open",
    "unresolved-type-slot",
    "code-dynamic",
    "code-nil",
    "unsafe-coerce",
  ] {
    kinds.entry(kind).or_insert(0);
  }
  for intent in [
    "unresolved",
    "intentional-js-ffi",
    "js-ffi-non-host",
    "intentional-macro-syntax",
    "intentional-type-slot-dynamic",
    "intentional-decode",
    "intentional-open",
    "explicit-unsafe",
    "declared-unit",
  ] {
    intents.entry(intent).or_insert(0);
  }

  let definitions = rows
    .iter()
    .filter(|_| !options.summary_only)
    .map(|row| {
      serde_json::json!({
        "id": format!("{}/{}", row.ns, row.def),
        "namespace": row.ns,
        "name": row.def,
        "occurrences": row.occurrences.iter().map(|occurrence| {
          let evidence = occurrence.unsafe_evidence.as_ref().map(|evidence| serde_json::json!({
            "source_form": evidence.source_form,
            "target_schema": evidence.target_schema,
            "js_ffi_feature": evidence.js_ffi_feature,
            "raw_adapter_namespace": evidence.raw_adapter_namespace,
          }));
          serde_json::json!({
            "kind": occurrence.kind.as_str(),
            "intent": occurrence.intent.as_str(),
            "detail": occurrence.detail,
            "path": occurrence.path,
            "evidence": evidence,
            "suggestion": weak_type_suggestion(occurrence),
          })
        }).collect::<Vec<_>>(),
      })
    })
    .collect::<Vec<_>>();
  let mut ids = rows.iter().map(|row| (row.ns.clone(), row.def.clone())).collect::<Vec<_>>();
  for boundary in &ffi_boundaries {
    if let Some((namespace, definition)) = boundary.definition.split_once('/') {
      ids.push((namespace.to_owned(), definition.to_owned()));
    }
  }
  for finding in &hygiene.findings {
    ids.push((finding.ns.clone(), finding.def.clone()));
  }
  ids.sort();
  ids.dedup();
  let hit_count = rows.iter().map(|row| row.occurrences.len()).sum::<usize>();
  let debt = WeakTypeDebtCounts::from_rows(rows);
  let mut diagnostics = vec![];
  if debt.unresolved_dynamic > 0 {
    diagnostics.push(serde_json::json!({
      "code": "W_DYNAMIC_TYPE_DEBT",
      "phase": "analysis",
      "severity": "warning",
      "message": format!("{} unresolved dynamic slot(s) erase static relationships used by generic binding, callback checking, and method specialization.", debt.unresolved_dynamic),
      "suggestion": "Prefer concrete types; use `:generics` when positions share a type and trait `:where` bounds when only capabilities are required. Keep `:dynamic` only at documented boundaries.",
    }));
  }
  if debt.unresolved_type_slots > 0 {
    diagnostics.push(serde_json::json!({
      "code": "W_TYPE_COVERAGE_GAPS",
      "phase": "analysis",
      "severity": "warning",
      "message": format!("{} type slot(s) are unbound for the selected entry and therefore accept every value as though they were Dynamic.", debt.unresolved_type_slots),
      "suggestion": "Bind each slot with `calcit config set-type-slot <slot> <namespace/definition>`; a `Dynamic` binding does not count as bound.",
    }));
  }
  if debt.nil_debt > 0 {
    diagnostics.push(serde_json::json!({
      "code": "W_NIL_TYPE_DEBT",
      "phase": "analysis",
      "severity": "warning",
      "message": format!("{} nil occurrence(s) are unresolved, or violate Unit returns.", debt.nil_debt),
      "suggestion": "Use `&unit` for no-value returns. Prefer Option for application absence and Result when failure details matter; keep JsNullish only at JavaScript FFI boundaries.",
    }));
  }
  if debt.unsafe_coercions > 0 {
    diagnostics.push(serde_json::json!({
      "code": "W_JS_FFI_UNTYPED_ACCESS",
      "phase": "analysis",
      "severity": "warning",
      "message": format!("{} explicit unsafe coercion(s) bypass static compatibility and need an audited runtime contract when they cross an untrusted boundary.", debt.unsafe_coercions),
      "suggestion": "Keep each assertion at a minimal trusted boundary, validate or normalize untrusted runtime data before application code consumes it, and add positive and negative runtime-contract tests.",
    }));
  }
  let ffi_boundary_count = ffi_boundaries.len();
  let schema_candidate_count = schema_candidates.len();
  let map_shape_candidate_count = structural_candidates.map_shapes.len();
  let dispatch_candidate_count = structural_candidates.dispatch.len();
  let ffi_boundary_rows = if options.summary_only { Vec::new() } else { ffi_boundaries };
  let schema_candidate_rows = if options.summary_only { Vec::new() } else { schema_candidates };
  let structural_candidate_rows = if options.summary_only {
    StructuralCandidates::default()
  } else {
    structural_candidates
  };
  let hygiene_finding_rows = if options.summary_only {
    Vec::new()
  } else {
    hygiene
      .findings
      .iter()
      .map(|finding| {
        serde_json::json!({
          "id": format!("{}/{}", finding.ns, finding.def),
          "namespace": finding.ns,
          "name": finding.def,
          "category": finding.category.as_str(),
          "symbol": finding.symbol,
          "path": finding.path,
          "suggestion": finding.suggestion,
        })
      })
      .collect::<Vec<_>>()
  };
  let envelope = serde_json::json!({
    "schema_version": 9,
    "command": "analyze.weak-types",
    "revision": analysis_revision(snapshot, &ids)?,
    "data": {
      "filters": {
        "namespace": options.ns,
        "namespace_prefix": options.ns_prefix,
        "only": options.only,
        "intent": options.intent,
        "include_dependencies": options.deps,
        "ffi_evidence": options.ffi_evidence,
        "schema_evidence": options.schema_evidence,
        "summary_only": options.summary_only,
        "incremental": options.incremental,
      },
      "summary": {
        "namespaces": namespaces.len(),
        "definitions": rows.len(),
        "hits": hit_count,
        "ffi_boundaries": ffi_boundary_count,
        "schema_candidates": schema_candidate_count,
        "map_shape_candidates": map_shape_candidate_count,
        "dispatch_candidates": dispatch_candidate_count,
        "kinds": kinds,
        "intents": intents,
        "hygiene": hygiene.summary,
      },
      "definitions": definitions,
      "hygiene_findings": hygiene_finding_rows,
      "evidence": {
        "ffi_boundaries": ffi_boundary_rows,
        "schema_candidates": schema_candidate_rows,
        "map_shapes": structural_candidate_rows.map_shapes,
        "dispatch": structural_candidate_rows.dispatch,
        "contract_status": "review-required",
        "runtime_trust_inferred": false,
      },
    },
    "diagnostics": diagnostics,
  });
  serde_json::to_string_pretty(&envelope).map_err(|error| format!("Failed to encode weak type JSON: {error}"))
}

pub fn format_check_types(options: &CheckTypesCommand, snapshot: &snapshot::Snapshot) -> Result<String, String> {
  let mut out = String::new();
  run_check_types_report(options, snapshot, &mut out)?;
  Ok(out)
}

pub fn format_check_types_with_rows(options: &CheckTypesCommand, rows: &[TypeCoverageRow]) -> Result<String, String> {
  let mut out = String::new();
  run_check_types_report_with_rows(options, rows, &mut out)?;
  Ok(out)
}

pub fn format_weak_types(options: &WeakTypesCommand, snapshot: &snapshot::Snapshot) -> Result<String, String> {
  let mut out = String::new();
  run_weak_types_report(options, snapshot, &mut out)?;
  Ok(out)
}

pub fn format_weak_types_with_rows(
  options: &WeakTypesCommand,
  snapshot: &snapshot::Snapshot,
  rows: &[WeakTypeRow],
) -> Result<String, String> {
  let mut out = String::new();
  run_weak_types_report_with_rows(options, snapshot, rows, &mut out)?;
  Ok(out)
}
