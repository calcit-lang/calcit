//! Type coverage and weak-type analysis for `calcit analyze`.
#![allow(dead_code)]

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use calcit_core::calcit::CalcitTypeAnnotation;
use calcit_core::snapshot;
use cirru_parser::Cirru;
use md5::{Digest, Md5};

pub mod hygiene;
pub mod inferred_dynamic;
pub mod legacy_migration;
pub mod option_nil_roundtrip;

mod entry_analysis;
mod ffi_boundary;
mod report;
mod weak_scan;
mod weak_types;

#[cfg(test)]
mod tests;

pub(crate) use entry_analysis::filter_type_coverage_rows;
pub use entry_analysis::{
  analyze_code_entry, analyze_param_arity, collect_type_coverage_rows, count_typed_params, extract_fn_schema_hints,
  validate_def_vs_schema,
};
pub use ffi_boundary::{
  FfiAdapterCandidate, FfiBoundaryEvidence, FfiBoundaryOperation, FfiHelperCandidate, FfiTraitCandidate, collect_ffi_boundary_evidence,
};
pub use hygiene::{HygieneCategory, HygieneFinding, HygieneReport, HygieneSummary, analyze_entry_hygiene, collect_hygiene_report};
pub use report::{
  format_check_types, format_check_types_json, format_check_types_json_with_rows, format_check_types_with_rows, format_weak_types,
  format_weak_types_json, format_weak_types_json_with_rows, format_weak_types_with_rows, run_check_types_report, run_weak_types_report,
};
pub use weak_types::{analyze_weak_types_entry, collect_weak_type_rows};
pub(crate) use weak_types::{collect_schema_candidates, collect_structural_candidates, filter_weak_type_rows};

#[cfg(test)]
use entry_analysis::{downgrade_coverage_for_dynamic_annotation, entry_schema_issues, render_cirru_inline};
#[cfg(test)]
use ffi_boundary::{defexternal_skeleton, ffi_import_bindings, is_defexternal_member_name};
use weak_scan::{QuoteContext, WeakTypeContext};
#[cfg(test)]
use weak_scan::{classify_unsafe_coerce_source, is_raw_adapter_namespace, js_ffi_host_reach};
#[cfg(test)]
use weak_types::{scan_schema_dynamic_annotation, weak_type_suggestion};

/// Analyze compiler-proven absent contracts without changing source declarations.
/// Failed proofs retain their original coverage; explicit Dynamic is never inferred.
pub fn with_proven_helper_contracts<'a>(
  snapshot: &'a snapshot::Snapshot,
  namespace: Option<&str>,
  namespace_prefix: Option<&str>,
  include_dependencies: bool,
) -> Result<Cow<'a, snapshot::Snapshot>, String> {
  let targets = scoped_definition_entries(snapshot, namespace, namespace_prefix, include_dependencies)?
    .into_iter()
    .filter(|(_, _, entry)| {
      snapshot::schema_annotation_is_missing(&entry.schema)
        && matches!(&entry.code, Cirru::List(items) if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defn"))
    })
    .map(|(ns, def, _)| (ns.to_owned(), def.to_owned()))
    .collect::<Vec<_>>();
  let mut effective = Cow::Borrowed(snapshot);
  if targets.is_empty() {
    return Ok(effective);
  }
  // A later analysis may compile with different strictness. Compiled
  // definitions do not encode that mode or replay their diagnostics.
  let _guard = crate::StrictTypesGuard::with_cache_clear(true, "query.type");
  if crate::cli_handlers::prepare_program_for_type_query(snapshot).is_err() {
    return Ok(effective);
  }
  for (namespace, definition) in targets {
    let warnings = RefCell::new(vec![]);
    let result = calcit_core::runner::preprocess::compile_source_def_for_snapshot(
      &namespace,
      &definition,
      &warnings,
      &calcit_core::call_stack::CallStackList::default(),
    );
    if result.is_err() || !warnings.borrow().is_empty() {
      // Cached compiled definitions do not replay diagnostics. Discard a failed
      // proof's cache before another target can reuse its dependencies as evidence.
      if crate::cli_handlers::prepare_program_for_type_query(snapshot).is_err() {
        break;
      }
      continue;
    }
    if let Some(schema) = calcit_core::program::lookup_compiled_def(&namespace, &definition)
      .and_then(|compiled| calcit_core::runner::preprocess::infer_static_type_from_expr(&compiled.preprocessed_code))
      .filter(|schema| matches!(schema.as_ref(), CalcitTypeAnnotation::Fn(_)))
    {
      effective
        .to_mut()
        .files
        .get_mut(&namespace)
        .expect("scoped namespace")
        .defs
        .get_mut(&definition)
        .expect("scoped definition")
        .schema = schema;
    }
  }
  Ok(effective)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DefKind {
  Data,
  Fn,
  Macro,
  Proc,
  Syntax,
  Other,
}

impl DefKind {
  pub fn as_str(self) -> &'static str {
    match self {
      DefKind::Data => "data",
      DefKind::Fn => "fn",
      DefKind::Macro => "macro",
      DefKind::Proc => "proc",
      DefKind::Syntax => "syntax",
      DefKind::Other => "other",
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CoverageLevel {
  None,
  Partial,
  Full,
}

impl CoverageLevel {
  pub fn as_str(self) -> &'static str {
    match self {
      CoverageLevel::None => "none",
      CoverageLevel::Partial => "partial",
      CoverageLevel::Full => "full",
    }
  }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TypeCoverageRow {
  pub ns: String,
  pub def: String,
  pub kind: DefKind,
  pub level: CoverageLevel,
  pub params: Vec<String>,
  pub param_annotations: BTreeMap<String, Vec<String>>,
  pub return_type_hints: Vec<String>,
  pub generics: Vec<String>,
  pub where_bounds: Vec<String>,
  pub data_type: Option<String>,
  pub schema_issues: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WeakTypeKind {
  SchemaDynamic,
  /// `AnyFn` / `AnyStruct` in a written schema (#2976).
  SchemaOpen,
  UnresolvedTypeSlot,
  CodeDynamic,
  CodeNil,
  UnsafeCoerce,
  /// `Dynamic` in a struct field, enum payload or union member. Reported only
  /// when selected with `--only data-dynamic`, so default reports and existing
  /// gates keep their counts.
  DataDynamic,
}

impl WeakTypeKind {
  pub fn as_str(&self) -> &'static str {
    match self {
      Self::SchemaDynamic => "schema-dynamic",
      Self::SchemaOpen => "schema-open",
      Self::UnresolvedTypeSlot => "unresolved-type-slot",
      Self::CodeDynamic => "code-dynamic",
      Self::CodeNil => "code-nil",
      Self::UnsafeCoerce => "unsafe-coerce",
      Self::DataDynamic => "data-dynamic",
    }
  }

  /// Every kind the analysis records. `all()` is the default filter and leaves
  /// out the opt-in `data-dynamic` kind.
  pub fn collected() -> BTreeSet<Self> {
    let mut kinds = Self::all();
    kinds.insert(Self::DataDynamic);
    kinds
  }

  pub fn all() -> BTreeSet<Self> {
    BTreeSet::from([
      Self::SchemaDynamic,
      Self::SchemaOpen,
      Self::UnresolvedTypeSlot,
      Self::CodeDynamic,
      Self::CodeNil,
      Self::UnsafeCoerce,
    ])
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WeakTypeIntent {
  Unresolved,
  IntentionalJsFfi,
  /// Dynamic in a `:js-ffi` function at a position that never reaches a host
  /// operation, such as Calcit props, states or callbacks passed through.
  JsFfiNonHost,
  IntentionalMacroSyntax,
  IntentionalTypeSlotDynamic,
  /// Dynamic input of a function whose schema declares `:decode-boundary`:
  /// a reviewed place that checks open data into a concrete type.
  IntentionalDecode,
  /// Dynamic inside a `Fn` schema that states why it stays open with
  /// `(:open :reflect|:decode|:host)`, or a calcit.core signature marked
  /// `(:open :intrinsic)` whose types the checker decides with a built-in rule.
  IntentionalOpen,
  ExplicitUnsafe,
  DeclaredUnit,
}

impl WeakTypeIntent {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Unresolved => "unresolved",
      Self::IntentionalJsFfi => "intentional-js-ffi",
      Self::JsFfiNonHost => "js-ffi-non-host",
      Self::IntentionalMacroSyntax => "intentional-macro-syntax",
      Self::IntentionalTypeSlotDynamic => "intentional-type-slot-dynamic",
      Self::IntentionalDecode => "intentional-decode",
      Self::IntentionalOpen => "intentional-open",
      Self::ExplicitUnsafe => "explicit-unsafe",
      Self::DeclaredUnit => "declared-unit",
    }
  }

  pub fn all() -> BTreeSet<Self> {
    BTreeSet::from([
      Self::Unresolved,
      Self::IntentionalJsFfi,
      Self::JsFfiNonHost,
      Self::IntentionalMacroSyntax,
      Self::IntentionalTypeSlotDynamic,
      Self::IntentionalDecode,
      Self::IntentionalOpen,
      Self::ExplicitUnsafe,
      Self::DeclaredUnit,
    ])
  }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WeakTypeOccurrence {
  pub kind: WeakTypeKind,
  pub intent: WeakTypeIntent,
  pub detail: String,
  pub path: String,
  pub unsafe_evidence: Option<UnsafeCoerceEvidence>,
}

/// Static evidence attached only to an explicit `unsafe-coerce` boundary.
/// It intentionally describes source *form*, not an inferred host value type:
/// `analyze weak-types` reads a Snapshot and never executes the program.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UnsafeCoerceEvidence {
  pub source_form: String,
  pub target_schema: String,
  pub js_ffi_feature: bool,
  pub raw_adapter_namespace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WeakTypeRow {
  pub ns: String,
  pub def: String,
  pub occurrences: Vec<WeakTypeOccurrence>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct MapShapeFieldCandidate {
  name: String,
  observed_types: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct MapShapeCandidate {
  diagnostic_code: &'static str,
  suggested_name: String,
  confidence: &'static str,
  fields: Vec<MapShapeFieldCandidate>,
  evidence_paths: Vec<String>,
  contract_status: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DispatchCandidate {
  diagnostic_code: &'static str,
  suggested_name: String,
  confidence: &'static str,
  variants: Vec<String>,
  evidence_paths: Vec<String>,
  contract_status: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct StructuralCandidates {
  pub map_shapes: Vec<MapShapeCandidate>,
  pub dispatch: Vec<DispatchCandidate>,
}

pub fn parse_weak_type_kinds(raw: &str) -> Result<BTreeSet<WeakTypeKind>, String> {
  let mut selected = BTreeSet::new();

  for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
    let kind = match item {
      "schema-dynamic" => WeakTypeKind::SchemaDynamic,
      "schema-open" => WeakTypeKind::SchemaOpen,
      "unresolved-type-slot" => WeakTypeKind::UnresolvedTypeSlot,
      "code-dynamic" => WeakTypeKind::CodeDynamic,
      "code-nil" => WeakTypeKind::CodeNil,
      "unsafe-coerce" => WeakTypeKind::UnsafeCoerce,
      "data-dynamic" => WeakTypeKind::DataDynamic,
      other => {
        return Err(format!(
          "Unknown weak-type filter `{other}`. Expected comma-separated values from: schema-dynamic, schema-open, unresolved-type-slot, code-dynamic, code-nil, unsafe-coerce, data-dynamic; or exactly one view: coverage, dynamic-method, deprecated-call, option-nil-roundtrip, inferred-dynamic"
        ));
      }
    };
    selected.insert(kind);
  }

  if selected.is_empty() {
    return Err(
      "Weak-type filter cannot be empty. Use comma-separated values from: schema-dynamic, schema-open, unresolved-type-slot, code-dynamic, code-nil, unsafe-coerce, data-dynamic"
        .to_owned(),
    );
  }

  Ok(selected)
}

pub fn parse_weak_type_intents(raw: &str) -> Result<BTreeSet<WeakTypeIntent>, String> {
  let mut selected = BTreeSet::new();

  for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
    let intent = match item {
      "unresolved" => WeakTypeIntent::Unresolved,
      "intentional-js-ffi" => WeakTypeIntent::IntentionalJsFfi,
      "js-ffi-non-host" => WeakTypeIntent::JsFfiNonHost,
      "intentional-macro-syntax" => WeakTypeIntent::IntentionalMacroSyntax,
      "intentional-type-slot-dynamic" => WeakTypeIntent::IntentionalTypeSlotDynamic,
      "intentional-decode" => WeakTypeIntent::IntentionalDecode,
      "intentional-open" => WeakTypeIntent::IntentionalOpen,
      "explicit-unsafe" => WeakTypeIntent::ExplicitUnsafe,
      "declared-unit" => WeakTypeIntent::DeclaredUnit,
      "declared-optional" => {
        return Err(
          "Weak-type intent `declared-optional` was removed with legacy Optional<T> in 0.33.0; nil returns are now `unresolved` or `declared-unit`".to_owned(),
        );
      }
      other => {
        return Err(format!(
          "Unknown weak-type intent `{other}`. Expected comma-separated values from: unresolved, intentional-js-ffi, js-ffi-non-host, intentional-macro-syntax, intentional-type-slot-dynamic, intentional-decode, intentional-open, explicit-unsafe, declared-unit"
        ));
      }
    };
    selected.insert(intent);
  }

  if selected.is_empty() {
    return Err(
      "Weak-type intent filter cannot be empty. Use comma-separated values from: unresolved, intentional-js-ffi, js-ffi-non-host, intentional-macro-syntax, intentional-type-slot-dynamic, intentional-decode, intentional-open, explicit-unsafe, declared-unit"
        .to_owned(),
    );
  }

  Ok(selected)
}

pub(super) fn format_cirru_path(root: &str, path: &[usize]) -> String {
  if path.is_empty() {
    root.to_owned()
  } else {
    let mut rendered = format!("{root}@");
    for (i, idx) in path.iter().enumerate() {
      if i > 0 {
        rendered.push('.');
      }
      rendered.push_str(&idx.to_string());
    }
    rendered
  }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct AnalysisScope<'a> {
  pub(super) namespace: Option<&'a str>,
  pub(super) namespace_prefix: Option<&'a str>,
  pub(super) include_dependencies: bool,
}

pub(super) fn visit_scoped_definitions<F>(snapshot: &snapshot::Snapshot, scope: AnalysisScope<'_>, mut visit: F) -> Result<(), String>
where
  F: FnMut(&str, &str, &snapshot::CodeEntry),
{
  if let Some(namespace) = scope.namespace
    && !snapshot.files.contains_key(namespace)
  {
    return Err(format!("Namespace not found: {namespace}"));
  }

  let package = snapshot.package.as_str();
  let package_prefix = format!("{package}.");
  let explicit_scope = scope.namespace.is_some() || scope.namespace_prefix.is_some();
  for (namespace, file) in &snapshot.files {
    if !explicit_scope && namespace.ends_with(".$meta") {
      continue;
    }
    if scope.namespace.is_some_and(|exact| namespace != exact) {
      continue;
    }
    if scope.namespace_prefix.is_some_and(|prefix| !namespace.starts_with(prefix)) {
      continue;
    }
    if !(scope.include_dependencies || explicit_scope || namespace == package || namespace.starts_with(&package_prefix)) {
      continue;
    }
    for (definition, entry) in &file.defs {
      visit(namespace, definition, entry);
    }
  }
  Ok(())
}

pub(crate) fn scoped_definition_entries<'a>(
  snapshot: &'a snapshot::Snapshot,
  namespace: Option<&str>,
  namespace_prefix: Option<&str>,
  include_dependencies: bool,
) -> Result<Vec<(&'a str, &'a str, &'a snapshot::CodeEntry)>, String> {
  if let Some(namespace) = namespace
    && !snapshot.files.contains_key(namespace)
  {
    return Err(format!("Namespace not found: {namespace}"));
  }
  let mut entries = Vec::new();
  let package = snapshot.package.as_str();
  let package_prefix = format!("{package}.");
  let explicit_scope = namespace.is_some() || namespace_prefix.is_some();
  for (current_namespace, file) in &snapshot.files {
    if !explicit_scope && current_namespace.ends_with(".$meta") {
      continue;
    }
    if namespace.is_some_and(|exact| current_namespace != exact) {
      continue;
    }
    if namespace_prefix.is_some_and(|prefix| !current_namespace.starts_with(prefix)) {
      continue;
    }
    if !(include_dependencies || explicit_scope || current_namespace == package || current_namespace.starts_with(&package_prefix)) {
      continue;
    }
    for (definition, entry) in &file.defs {
      entries.push((current_namespace.as_str(), definition.as_str(), entry));
    }
  }
  entries.sort_by(|left, right| left.0.cmp(right.0).then(left.1.cmp(right.1)));
  Ok(entries)
}

pub fn parse_coverage_levels(raw: &str) -> Result<BTreeSet<CoverageLevel>, String> {
  let mut selected: BTreeSet<CoverageLevel> = BTreeSet::new();

  for part in raw.split(',') {
    let token = part.trim().to_ascii_lowercase();
    if token.is_empty() {
      continue;
    }

    match token.as_str() {
      "none" => {
        selected.insert(CoverageLevel::None);
      }
      "partial" => {
        selected.insert(CoverageLevel::Partial);
      }
      "full" => {
        selected.insert(CoverageLevel::Full);
      }
      _ => {
        return Err(format!(
          "Unknown coverage level `{token}` in --only. Expected comma-separated values from: none,partial,full"
        ));
      }
    }
  }

  if selected.is_empty() {
    return Err("`--only` is empty. Use one or more of: none,partial,full".to_string());
  }

  Ok(selected)
}

pub fn analysis_revision(snapshot: &snapshot::Snapshot, definitions: &[(String, String)]) -> Result<String, String> {
  let mut ids = definitions.to_vec();
  ids.sort();
  ids.dedup();
  let mut hasher = Md5::new();
  for (namespace, definition) in ids {
    let entry = snapshot
      .files
      .get(&namespace)
      .and_then(|file| file.defs.get(&definition))
      .ok_or_else(|| format!("Definition disappeared while computing analysis revision: {namespace}/{definition}"))?;
    let revision = snapshot::definition_revision(entry)?;
    let id = format!("{namespace}/{definition}");
    hasher.update((id.len() as u64).to_le_bytes());
    hasher.update(id.as_bytes());
    hasher.update(revision.as_bytes());
  }
  Ok(format!("md5:{}", hex::encode(hasher.finalize())))
}
