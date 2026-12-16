use std::collections::{BTreeMap, BTreeSet};

use crate::cli_args::WeakTypesCommand;
use calcit_core::calcit::CalcitTypeAnnotation;
use calcit_core::snapshot;
use cirru_parser::Cirru;

use super::entry_analysis::render_cirru_inline;
use super::weak_scan::{QuoteContext, is_raw_adapter_namespace};
use super::weak_types::scan_schema_dynamic_annotation;
use super::{AnalysisScope, format_cirru_path, visit_scoped_definitions};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FfiBoundaryOperation {
  pub kind: String,
  pub classification: String,
  pub source: String,
  pub member: Option<String>,
  pub path: String,
  pub nullable_evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FfiHelperCandidate {
  pub definition: String,
  pub origin: String,
  pub compatibility: String,
  pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FfiTraitCandidate {
  pub receiver: String,
  pub suggested_name: String,
  pub fields: Vec<String>,
  pub methods: Vec<String>,
  pub contract_status: String,
  /// Paste-ready `defexternal` starting point; payload types stay `Dynamic`
  /// placeholders until a reviewer refines the contract.
  pub defexternal_skeleton: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FfiAdapterCandidate {
  pub source: String,
  pub suggested_definition: String,
  pub schema_cirru_edn: String,
  pub contract_status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FfiBoundaryEvidence {
  pub diagnostic_code: String,
  pub definition: String,
  pub classification: String,
  pub target: String,
  pub js_ffi_feature: bool,
  pub raw_adapter_namespace: bool,
  pub operations: Vec<FfiBoundaryOperation>,
  pub unsafe_paths: Vec<String>,
  pub callers: Vec<String>,
  pub helper_candidates: Vec<FfiHelperCandidate>,
  pub trait_candidates: Vec<FfiTraitCandidate>,
  pub adapter_candidates: Vec<FfiAdapterCandidate>,
  pub provenance: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FfiImportBinding {
  pub(super) source: String,
  pub(super) member: Option<String>,
}

fn schema_has_js_ffi(schema: &CalcitTypeAnnotation) -> bool {
  match schema {
    CalcitTypeAnnotation::Fn(annotation) => annotation.features.iter().any(|feature| feature.ref_str() == "js-ffi"),
    CalcitTypeAnnotation::Macro(annotation) => annotation.features.iter().any(|feature| feature.ref_str() == "js-ffi"),
    _ => false,
  }
}

pub(super) fn ffi_import_bindings(code: &Cirru, namespace: &str) -> Result<BTreeMap<String, FfiImportBinding>, String> {
  use calcit_core::program::ImportRule;

  Ok(
    calcit_core::program::extract_import_map(code, namespace)?
      .into_iter()
      .filter_map(|(local, rule)| {
        // Default imports are JS bindings; aliases/references need a string
        // module origin, just as preprocessing and JS emission require.
        let (source, member) = match rule.as_ref() {
          ImportRule::NsDefault(source) => (source, Some("default".to_owned())),
          ImportRule::NsAs(source) if source.starts_with(['|', '"']) => (source, None),
          ImportRule::NsReferDef(source, member) if source.starts_with(['|', '"']) => (source, Some(member.to_string())),
          _ => return None,
        };
        Some((
          local.to_string(),
          FfiImportBinding {
            source: source.trim_start_matches(['|', '"']).to_owned(),
            member,
          },
        ))
      })
      .collect(),
  )
}

fn ffi_member_operation(head: &str) -> Option<(&'static str, &'static str, bool)> {
  if head.starts_with(".?!") {
    Some(("optional-method-call", ".?!", true))
  } else if head.starts_with(".?-") {
    Some(("optional-field-read", ".?-", true))
  } else if head.starts_with(".!") {
    Some(("method-call", ".!", false))
  } else if head.starts_with(".-") {
    Some(("field-read", ".-", false))
  } else {
    None
  }
}

pub(super) fn ffi_postfix_operation(head: &str) -> Option<(String, String, &'static str, bool)> {
  for (marker, kind, optional) in [
    (".?!", "optional-method-call", true),
    (".?-", "optional-field-read", true),
    (".!", "method-call", false),
    (".-", "field-read", false),
  ] {
    if let Some((receiver, member)) = head.split_once(marker)
      && !receiver.is_empty()
      && !member.is_empty()
    {
      return Some((receiver.to_owned(), member.to_owned(), kind, optional));
    }
  }
  None
}

fn ffi_classification(source: &str, import_source: Option<&str>, target: Option<snapshot::SnapshotTarget>) -> &'static str {
  let lowered = format!("{} {}", source, import_source.unwrap_or_default()).to_ascii_lowercase();
  if lowered.contains("webgpu")
    || lowered.contains("navigator.gpu")
    || lowered
      .split(|character: char| !character.is_ascii_alphanumeric())
      .any(|part| part == "gpu")
  {
    "webgpu"
  } else if import_source.is_some() {
    let package = import_source.unwrap_or_default().trim_start_matches("node:");
    if matches!(
      package,
      "assert"
        | "buffer"
        | "child_process"
        | "crypto"
        | "events"
        | "fs"
        | "http"
        | "https"
        | "os"
        | "path"
        | "process"
        | "stream"
        | "url"
        | "util"
    ) {
      "node"
    } else {
      "npm-import"
    }
  } else if [
    "js/window",
    "js/document",
    "js/navigator",
    "js/location",
    "js/localstorage",
    "js/sessionstorage",
  ]
  .iter()
  .any(|prefix| lowered.contains(prefix))
  {
    "browser"
  } else if ["js/process", "js/buffer", "js/global", "js/__dirname", "js/__filename"]
    .iter()
    .any(|prefix| lowered.contains(prefix))
  {
    "node"
  } else {
    match target {
      Some(snapshot::SnapshotTarget::Browser) => "browser",
      Some(snapshot::SnapshotTarget::Node) => "node",
      _ => "unknown-host",
    }
  }
}

fn push_ffi_operation(
  operations: &mut Vec<FfiBoundaryOperation>,
  kind: &str,
  source: String,
  member: Option<String>,
  path: &[usize],
  optional: bool,
) {
  operations.push(FfiBoundaryOperation {
    kind: kind.to_owned(),
    classification: "unknown-host".to_owned(),
    source,
    member,
    path: format_cirru_path("code", path),
    nullable_evidence: if optional { "optional-access" } else { "not-proven" }.to_owned(),
  });
}

fn scan_ffi_operations(
  node: &Cirru,
  path: &mut Vec<usize>,
  quote_context: QuoteContext,
  imports: &BTreeMap<String, FfiImportBinding>,
  operations: &mut Vec<FfiBoundaryOperation>,
) {
  let Cirru::List(items) = node else {
    return;
  };
  let head = items.first().and_then(|item| match item {
    Cirru::Leaf(value) => Some(value.as_ref()),
    _ => None,
  });
  if !quote_context.is_quoted()
    && let Some(head) = head
  {
    if head.starts_with("js/") {
      push_ffi_operation(operations, "raw-js-call", head.to_owned(), None, path, false);
    } else if head == "unsafe-coerce" {
      let source = items
        .get(1)
        .map(render_cirru_inline)
        .unwrap_or_else(|| "<missing-value>".to_owned());
      push_ffi_operation(operations, "unsafe-coerce", source, None, path, false);
    } else if let Some((kind, marker, optional)) = ffi_member_operation(head) {
      let receiver = items
        .get(1)
        .map(render_cirru_inline)
        .unwrap_or_else(|| "<missing-receiver>".to_owned());
      push_ffi_operation(
        operations,
        kind,
        receiver,
        Some(head.trim_start_matches(marker).to_owned()),
        path,
        optional,
      );
    } else if let Some((receiver, member, kind, optional)) = ffi_postfix_operation(head) {
      push_ffi_operation(operations, kind, receiver, Some(member), path, optional);
    } else if let Some(js_op) = calcit_core::ffi_boundary::js_syntax_proc_name(head)
      && matches!(js_op, "aget" | "aset" | "js-get" | "js-set")
    {
      let receiver = items
        .get(1)
        .map(render_cirru_inline)
        .unwrap_or_else(|| "<missing-receiver>".to_owned());
      let member = items.get(2).map(render_cirru_inline);
      push_ffi_operation(operations, js_op, receiver, member, path, false);
    } else if let Some((binding, export)) = head.split_once('/')
      && imports.contains_key(binding)
    {
      push_ffi_operation(
        operations,
        "module-call",
        format!("{binding}/{export}"),
        Some(export.to_owned()),
        path,
        false,
      );
    } else if let Some(member) = imports.get(head).and_then(|binding| binding.member.as_ref()) {
      push_ffi_operation(operations, "module-call", head.to_owned(), Some(member.to_owned()), path, false);
    }
  }
  for (index, child) in items.iter().enumerate() {
    path.push(index);
    scan_ffi_operations(child, path, quote_context.for_child(head, index), imports, operations);
    path.pop();
  }
}

fn code_calls_definition(code: &Cirru, caller_namespace: &str, namespace: &str, definition: &str) -> bool {
  fn visit(node: &Cirru, caller_namespace: &str, namespace: &str, definition: &str, quote_context: QuoteContext) -> bool {
    let Cirru::List(items) = node else {
      return false;
    };
    let head = items.first().and_then(|item| match item {
      Cirru::Leaf(value) => Some(value.as_ref()),
      _ => None,
    });
    if !quote_context.is_quoted()
      && head.is_some_and(|head| {
        (caller_namespace == namespace && head == definition) || head == format!("{namespace}/{definition}").as_str()
      })
    {
      return true;
    }
    items
      .iter()
      .enumerate()
      .any(|(index, item)| visit(item, caller_namespace, namespace, definition, quote_context.for_child(head, index)))
  }

  visit(code, caller_namespace, namespace, definition, QuoteContext::default())
}

fn ffi_target_name(entry: &snapshot::CodeEntry, fallback: Option<snapshot::SnapshotTarget>) -> Result<String, String> {
  let target = entry
    .ffi
    .as_ref()
    .map(snapshot::parse_ffi_target)
    .transpose()?
    .flatten()
    .or(fallback);
  Ok(
    target
      .map(|target| target.as_str().to_owned())
      .unwrap_or_else(|| "unspecified".to_owned()),
  )
}

fn selected_js_implementation(
  ns: &str,
  entry: &snapshot::CodeEntry,
) -> Result<Option<calcit_core::js_ffi_source::JsFfiImplementation>, String> {
  entry
    .ffi
    .as_ref()
    .map(|ffi| calcit_core::js_ffi_source::validate_js_source_in(ffi, &entry.schema, ns))
    .transpose()
    .map(Option::flatten)
}

fn schema_cirru_edn(schema: &CalcitTypeAnnotation) -> Result<String, String> {
  cirru_edn::format(&snapshot::schema_annotation_to_edn(schema), true)
    .map_err(|error| format!("Failed to render FFI adapter schema: {error}"))
}

fn suggested_trait_name(definition: &str) -> String {
  let mut out = String::new();
  let mut uppercase = true;
  for character in definition.chars() {
    if character.is_ascii_alphanumeric() {
      if uppercase {
        out.extend(character.to_uppercase());
        uppercase = false;
      } else {
        out.push(character);
      }
    } else {
      uppercase = true;
    }
  }
  if out.is_empty() {
    "HostBoundary".to_owned()
  } else if out.ends_with("Host") {
    out
  } else {
    format!("{out}Host")
  }
}

/// Whether a detected host member can be written as a Calcit `defexternal`
/// field tag or method symbol. Index/string keys from raw `aget`/`js-get`
/// operations are not expressible as trait members.
pub(super) fn is_defexternal_member_name(name: &str) -> bool {
  let mut chars = name.chars();
  let Some(first) = chars.next() else {
    return false;
  };
  if !(first.is_ascii_alphabetic() || first == '_') {
    return false;
  }
  name
    .chars()
    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '?' | '!' | '*' | '<' | '>' | '=' | '+' | '-' | '/'))
}

/// Build a paste-ready `defexternal` starting point for a detected host boundary.
/// Field and method payload types are unknown from member access alone, so the
/// skeleton keeps `Dynamic` placeholders and stays review-required; callers must
/// refine the contract before it can pass a strict quality gate. Returns an empty
/// string when no detected member is expressible as a trait member.
pub(super) fn defexternal_skeleton(name: &str, target: &str, fields: &[String], methods: &[String]) -> String {
  let fields: Vec<&String> = fields.iter().filter(|field| is_defexternal_member_name(field)).collect();
  let methods: Vec<&String> = methods.iter().filter(|method| is_defexternal_member_name(method)).collect();
  if fields.is_empty() && methods.is_empty() {
    return String::new();
  }
  let mut lines = vec![format!("defexternal {name}")];
  if !target.is_empty() && target != "unspecified" && target != "invalid" {
    lines.push(format!("  :target :{target}"));
  }
  for field in fields {
    lines.push(format!("  :{field} 'Dynamic"));
  }
  for method in methods {
    lines.push(format!("  .{method} $ :: 'Fn $ {{}} (:args $ [] '{name}) (:return 'Dynamic)"));
  }
  lines.join("\n")
}

pub fn collect_ffi_boundary_evidence(
  options: &WeakTypesCommand,
  snapshot: &snapshot::Snapshot,
) -> Result<Vec<FfiBoundaryEvidence>, String> {
  let active_target = snapshot.active_entry().ok().and_then(|entry| entry.target);
  let package_prefix = format!("{}.", snapshot.package);
  let mut boundaries = Vec::new();
  let mut target_error = None;
  let mut import_namespace = None;
  let mut imports = BTreeMap::new();

  visit_scoped_definitions(
    snapshot,
    AnalysisScope {
      namespace: options.ns.as_deref(),
      namespace_prefix: options.ns_prefix.as_deref(),
      include_dependencies: options.deps,
    },
    |namespace, definition, entry| {
      if target_error.is_some() {
        return;
      }
      // The visitor groups definitions by namespace; resolve imports and emit its advice only once.
      if import_namespace.as_deref() != Some(namespace) {
        imports = match snapshot
          .files
          .get(namespace)
          .map(|file| ffi_import_bindings(&file.ns.code, namespace))
          .transpose()
        {
          Ok(imports) => imports.unwrap_or_default(),
          Err(error) => {
            target_error = Some(error);
            return;
          }
        };
        import_namespace = Some(namespace.to_owned());
      }
      let js_implementation = match selected_js_implementation(namespace, entry) {
        Ok(implementation) => implementation,
        Err(error) => {
          target_error = Some(format!("Invalid FFI metadata for {namespace}/{definition}: {error}"));
          return;
        }
      };
      let mut operations = Vec::new();
      // Opaque JS has declaration evidence, not operations inferred from a
      // shadow Cirru body which is neither emitted nor executed.
      if js_implementation.is_none() {
        scan_ffi_operations(&entry.code, &mut Vec::new(), QuoteContext::default(), &imports, &mut operations);
      }
      operations.sort_by(|left, right| left.path.cmp(&right.path).then(left.kind.cmp(&right.kind)));
      operations.dedup();

      let js_ffi_feature = schema_has_js_ffi(entry.schema.as_ref());
      if operations.is_empty() && !js_ffi_feature && entry.ffi.is_none() {
        return;
      }

      let target = match ffi_target_name(entry, active_target) {
        Ok(target) => target,
        Err(error) => {
          target_error = Some(format!("Invalid FFI metadata for {namespace}/{definition}: {error}"));
          return;
        }
      };

      let mut classifications = BTreeSet::new();
      for operation in &mut operations {
        let import_source = operation
          .source
          .split_once('/')
          .and_then(|(binding, _)| imports.get(binding))
          .or_else(|| imports.get(&operation.source))
          .map(|binding| binding.source.as_str());
        let classification = ffi_classification(&operation.source, import_source, active_target);
        operation.classification = classification.to_owned();
        classifications.insert(classification);
      }
      if classifications.is_empty() {
        let target = entry
          .ffi
          .as_ref()
          .and_then(|ffi| snapshot::parse_ffi_target(ffi).ok().flatten())
          .or(active_target);
        classifications.insert(ffi_classification("", None, target));
      }
      let classification = if classifications.len() == 1 {
        classifications.iter().next().copied().unwrap_or("unknown-host").to_owned()
      } else {
        "mixed".to_owned()
      };

      let unsafe_paths = operations
        .iter()
        .filter(|operation| operation.kind == "unsafe-coerce")
        .map(|operation| operation.path.clone())
        .collect::<Vec<_>>();

      let mut callers = Vec::new();
      for (caller_ns, file) in &snapshot.files {
        for (caller_def, caller_entry) in &file.defs {
          if caller_ns == namespace && caller_def == definition {
            continue;
          }
          match selected_js_implementation(caller_ns, caller_entry) {
            Ok(Some(_)) => continue,
            Ok(None) => {}
            Err(error) => {
              target_error = Some(format!("Invalid FFI metadata for {caller_ns}/{caller_def}: {error}"));
              return;
            }
          }
          if code_calls_definition(&caller_entry.code, caller_ns, namespace, definition) {
            callers.push(format!("{caller_ns}/{caller_def}"));
          }
        }
      }
      callers.sort();
      callers.dedup();

      let schema_is_concrete = {
        let mut findings = Vec::new();
        scan_schema_dynamic_annotation(entry.schema.as_ref(), "schema", "root", &mut findings);
        findings.is_empty() && !matches!(entry.schema.as_ref(), CalcitTypeAnnotation::Dynamic)
      };
      let mut helper_candidates = Vec::new();
      if schema_is_concrete && js_implementation.is_none() {
        for (candidate_ns, file) in &snapshot.files {
          for (candidate_def, candidate) in &file.defs {
            if candidate_ns == namespace && candidate_def == definition {
              continue;
            }
            if candidate.schema != entry.schema || !schema_has_js_ffi(candidate.schema.as_ref()) {
              continue;
            }
            let candidate_target = ffi_target_name(candidate, active_target).unwrap_or_else(|_| "invalid".to_owned());
            if target != "unspecified" && candidate_target != "unspecified" && candidate_target != target {
              continue;
            }
            let project_candidate = candidate_ns == &snapshot.package || candidate_ns.starts_with(&package_prefix);
            helper_candidates.push(FfiHelperCandidate {
              definition: format!("{candidate_ns}/{candidate_def}"),
              origin: if project_candidate { "project" } else { "dependency" }.to_owned(),
              compatibility: "exact-schema".to_owned(),
              target: candidate_target,
            });
          }
        }
      }
      helper_candidates.sort_by(|left, right| {
        let left_rank = if left.origin == "dependency" { 0 } else { 1 };
        let right_rank = if right.origin == "dependency" { 0 } else { 1 };
        left_rank.cmp(&right_rank).then(left.definition.cmp(&right.definition))
      });

      let mut member_groups = BTreeMap::<String, (BTreeSet<String>, BTreeSet<String>)>::new();
      for operation in &operations {
        if operation.kind == "module-call" {
          continue;
        }
        let Some(member) = &operation.member else {
          continue;
        };
        let group = member_groups.entry(operation.source.clone()).or_default();
        if operation.kind.contains("method") {
          group.1.insert(member.clone());
        } else if matches!(
          operation.kind.as_str(),
          "field-read" | "optional-field-read" | "aget" | "aset" | "js-get" | "js-set"
        ) {
          group.0.insert(member.clone());
        }
      }
      let trait_candidates = member_groups
        .into_iter()
        .filter(|(_, (fields, methods))| !fields.is_empty() || !methods.is_empty())
        .map(|(receiver, (fields, methods))| {
          let suggested_name = suggested_trait_name(definition);
          let fields: Vec<String> = fields.into_iter().collect();
          let methods: Vec<String> = methods.into_iter().collect();
          FfiTraitCandidate {
            receiver,
            defexternal_skeleton: defexternal_skeleton(&suggested_name, &target, &fields, &methods),
            suggested_name,
            fields,
            methods,
            contract_status: "review-required".to_owned(),
          }
        })
        .collect::<Vec<_>>();

      let schema = schema_cirru_edn(entry.schema.as_ref()).unwrap_or_else(|error| format!("<unavailable: {error}>"));
      let mut adapter_sources = BTreeSet::new();
      for operation in &operations {
        if operation.kind != "module-call" {
          continue;
        }
        if let Some((binding, export)) = operation.source.split_once('/')
          && let Some(import) = imports.get(binding)
        {
          adapter_sources.insert(format!("{}/{}", import.source, export));
        } else if let Some(import) = imports.get(&operation.source)
          && let Some(member) = &operation.member
        {
          adapter_sources.insert(format!("{}/{member}", import.source));
        }
      }
      let adapter_candidates = adapter_sources
        .into_iter()
        .map(|source| FfiAdapterCandidate {
          source,
          suggested_definition: format!("{definition}-adapter"),
          schema_cirru_edn: schema.clone(),
          contract_status: "review-required".to_owned(),
        })
        .collect();

      boundaries.push(FfiBoundaryEvidence {
        diagnostic_code: "I_FFI_BOUNDARY_EVIDENCE".to_owned(),
        definition: format!("{namespace}/{definition}"),
        classification,
        target,
        js_ffi_feature,
        raw_adapter_namespace: is_raw_adapter_namespace(namespace),
        operations,
        unsafe_paths,
        callers,
        helper_candidates,
        trait_candidates,
        adapter_candidates,
        provenance: match js_implementation {
          Some(implementation) => vec![
            match implementation.source {
              calcit_core::js_ffi_source::JsFfiSource::Inline(_) => "js-inline".to_owned(),
              calcit_core::js_ffi_source::JsFfiSource::File { path } => format!("js-file:{path}"),
            },
            "declared-schema".to_owned(),
            "no-runtime-trust-inference".to_owned(),
          ],
          None => vec![
            "snapshot-source".to_owned(),
            "declared-schema".to_owned(),
            "namespace-imports".to_owned(),
            "no-runtime-trust-inference".to_owned(),
          ],
        },
      });
    },
  )?;

  if let Some(error) = target_error {
    return Err(error);
  }

  boundaries.sort_by(|left, right| left.definition.cmp(&right.definition));
  Ok(boundaries)
}
