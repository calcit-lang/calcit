//! `query context` handler, method contract formatting, and JS FFI query metadata.

use super::schema::{
  ProcFailureInfo, RuntimeCallArity, SpecialBuiltinQueryMeta, canonical_schema_cirru, core_proc_failure, core_runtime_call_arity,
  format_query_schema, lookup_special_builtin_query_meta, render_proc_failure, render_runtime_call_arity,
};
use super::type_query::{
  format_type_query_annotation, prepare_program_code_data_for_query, prepare_program_for_type_query, warning_to_context_diagnostic,
};
use super::usages::collect_usages_from_snapshot;
use super::{
  QueryRenderFormat, SemanticQueryEnvelope, cirru_to_json, count_cirru_nodes, emit_query_structured, load_module_with_sources_silent,
  load_snapshot_for_context, namespace_source, parse_query_render_format, parse_target, semantic_revision, truncate_chars,
};
use crate::call_tree::{CallTreeAnalyzer, CallTreeConfig};
use crate::cli_args::QueryContextCommand;
use crate::cli_handlers::common::{format_path, markdown_fenced_block, print_cli_warning_block, resolve_definition_lookup};
use crate::cli_handlers::stdout::cli_print as print;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::Calcit;
use calcit_core::call_stack::CallStackList;
use calcit_core::js_ffi_source::{JsFfiSource, parse_js_source};
use calcit_core::snapshot;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use serde::Serialize;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextCallTypes {
  pub(super) parameters: Vec<serde_json::Value>,
  pub(super) rest: Option<serde_json::Value>,
  pub(super) returns: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextMethod {
  pub(super) name: String,
  pub(super) origin: String,
  pub(super) status: &'static str,
  pub(super) parameter_types: Option<Vec<String>>,
  pub(super) rest_type: Option<String>,
  pub(super) return_type: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) call_types: Option<ContextCallTypes>,
  pub(super) generics: Vec<String>,
  pub(super) bounds: Vec<String>,
  pub(super) features: Vec<String>,
  pub(super) definition: Option<String>,
  pub(super) detail: Option<String>,
}

pub(super) fn context_method(
  descriptor: runner::preprocess::StaticMethodDescriptor,
  contract: runner::preprocess::StaticMethodContract,
) -> ContextMethod {
  let call_types = method_call_types(&contract);
  ContextMethod {
    name: descriptor.name,
    origin: descriptor.origin,
    status: contract.status,
    parameter_types: contract
      .arg_types
      .map(|args| args.iter().map(|annotation| annotation.describe()).collect()),
    rest_type: contract.rest_type.map(|annotation| annotation.describe()),
    return_type: contract.return_type.map(|annotation| annotation.describe()),
    call_types,
    generics: contract
      .generics
      .into_iter()
      .map(|name| match CalcitTypeAnnotation::TypeVar(Arc::from(name)).to_type_edn() {
        cirru_edn::Edn::Symbol(source) => source.to_string(),
        _ => unreachable!("a type variable projects to its source symbol"),
      })
      .collect(),
    bounds: contract.bounds,
    features: contract.features,
    definition: contract.definition,
    detail: contract.detail,
  }
}

/// Export the already resolved contract as syntax nodes, not display strings.
pub(super) fn method_call_types(contract: &runner::preprocess::StaticMethodContract) -> Option<ContextCallTypes> {
  if contract.status != "proven" {
    return None;
  }
  let node = |annotation: &CalcitTypeAnnotation| {
    canonical_schema_cirru(annotation, true)
      .ok()
      .flatten()
      .map(|cirru| cirru_to_json(&cirru))
  };
  Some(ContextCallTypes {
    parameters: contract
      .arg_types
      .as_ref()?
      .iter()
      .map(|annotation| node(annotation))
      .collect::<Option<Vec<_>>>()?,
    rest: match contract.rest_type.as_ref() {
      Some(annotation) => Some(node(annotation)?),
      None => None,
    },
    returns: node(contract.return_type.as_ref()?)?,
  })
}

pub(super) fn method_contract_fingerprint(methods: &Option<Vec<ContextMethod>>) -> Result<String, String> {
  serde_json::to_string(methods).map_err(|error| format!("Failed to encode method contracts for revision: {error}"))
}

pub(super) fn render_context_method(method: &ContextMethod) -> String {
  let mut rendered = format!("- `{}` (`{}`): {}", method.name, method.origin, method.status);
  if !method.generics.is_empty() {
    let generics = method.generics.iter().map(|name| format!("'{name}")).collect::<Vec<_>>();
    rendered.push_str(&format!(" for<{}>", generics.join(", ")));
  }
  if let (Some(args), Some(result)) = (&method.parameter_types, &method.return_type) {
    let mut parameters = args.clone();
    if let Some(rest) = &method.rest_type {
      parameters.push(format!("...{rest}"));
    }
    rendered.push_str(&format!(" `({}) -> {result}`", parameters.join(", ")));
  }
  if !method.bounds.is_empty() {
    rendered.push_str(&format!("; where {}", method.bounds.join(", ")));
  }
  if !method.features.is_empty() {
    rendered.push_str(&format!("; features {}", method.features.join(", ")));
  }
  if let Some(definition) = &method.definition {
    rendered.push_str(&format!("; `calcit query context '{definition}'`"));
  }
  if let Some(detail) = &method.detail {
    rendered.push_str(&format!("; {detail}"));
  }
  rendered
}

pub(super) fn render_type_query_methods(methods: &[ContextMethod]) -> String {
  let mut out = String::new();
  let _ = writeln!(&mut out, "Count: {}\n", methods.len());
  for method in methods {
    let _ = writeln!(&mut out, "{}", render_context_method(method));
  }
  out
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextCollection<T> {
  pub(super) total: usize,
  pub(super) returned: usize,
  pub(super) truncated: bool,
  pub(super) items: Vec<T>,
}

impl<T> ContextCollection<T> {
  fn new(total: usize, items: Vec<T>) -> Self {
    let returned = items.len();
    Self {
      total,
      returned,
      truncated: returned < total,
      items,
    }
  }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextCode {
  pub(super) root: &'static str,
  pub(super) nodes: usize,
  pub(super) cirru: String,
  pub(super) tree: Option<serde_json::Value>,
  pub(super) truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextExample {
  pub(super) index: usize,
  pub(super) cirru: String,
  pub(super) tree: Option<serde_json::Value>,
  pub(super) truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextTest {
  pub(super) name: String,
  pub(super) tags: Vec<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) expect_trap: Option<String>,
  pub(super) cirru: String,
  pub(super) tree: Option<serde_json::Value>,
  pub(super) truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextDependency {
  pub(super) id: String,
  pub(super) source: String,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextUsage {
  pub(super) id: String,
  pub(super) source: String,
  pub(super) area: String,
  pub(super) paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextDocLink {
  pub(super) id: String,
  pub(super) path: String,
  pub(super) title: Option<String>,
  pub(super) summary: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ContextDiagnostic {
  pub(super) code: String,
  pub(super) phase: &'static str,
  pub(super) severity: &'static str,
  pub(super) message: String,
  pub(super) path: Option<String>,
  pub(super) intent: Option<String>,
  pub(super) provenance: Vec<calcit_core::calcit::CalcitErrProvenance>,
}

#[derive(Debug, Serialize)]
pub(super) struct DefinitionContextData {
  pub(super) id: String,
  pub(super) uri: String,
  pub(super) source: String,
  pub(super) kind: String,
  pub(super) layer: &'static str,
  pub(super) coverage: String,
  pub(super) doc: Option<String>,
  pub(super) doc_truncated: bool,
  pub(super) tags: Vec<String>,
  pub(super) schema: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) inferred_schema: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) runtime_arity: Option<RuntimeCallArity>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) failure: Option<ProcFailureInfo>,
  pub(super) features: Vec<String>,
  pub(super) js_ffi: Option<JsFfiQueryInfo>,
  pub(super) code: ContextCode,
  pub(super) examples: ContextCollection<ContextExample>,
  pub(super) tests: ContextCollection<ContextTest>,
  pub(super) dependencies: ContextCollection<ContextDependency>,
  pub(super) usages: ContextCollection<ContextUsage>,
  pub(super) docs: ContextCollection<ContextDocLink>,
  pub(super) static_methods: Option<ContextCollection<ContextMethod>>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct JsFfiQueryInfo {
  pub(super) target: Option<String>,
  pub(super) owner_module: Option<String>,
  pub(super) owner_version: Option<String>,
  pub(super) module_root: Option<String>,
  pub(super) source_kind: Option<&'static str>,
  pub(super) source_file: Option<String>,
  pub(super) modules: BTreeMap<String, String>,
  pub(super) metadata_error: Option<String>,
}

pub(super) fn js_ffi_owner(input_path: &str, snapshot: &snapshot::Snapshot, namespace: &str) -> Option<calcit_core::JsNamespaceSource> {
  let base_dir = Path::new(input_path).parent().unwrap_or_else(|| Path::new("."));
  if snapshot.files.contains_key(namespace) && namespace_source(snapshot, namespace) == "project" {
    return Some(calcit_core::JsNamespaceSource {
      module: snapshot.package.clone(),
      version: calcit_core::module_manifest_version(base_dir)
        .ok()
        .flatten()
        .unwrap_or_else(|| snapshot.version.clone()),
      root: base_dir.to_path_buf(),
    });
  }
  let module_folder = calcit_core::project_module_folder(base_dir);
  let module_paths =
    calcit_core::resolve_effective_module_paths(&snapshot.active_entry().ok()?.modules, base_dir, &module_folder, false).ok()?;
  for module_path in &module_paths {
    if let Ok(loaded) = load_module_with_sources_silent(module_path, base_dir, &module_folder)
      && let Some(owner) = loaded.namespace_sources.get(namespace)
    {
      return Some(owner.clone());
    }
  }
  None
}

pub(super) fn js_ffi_query_info(
  input_path: &str,
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  ffi: &cirru_edn::Edn,
) -> Option<JsFfiQueryInfo> {
  snapshot::ffi_metadata_value(ffi, "js")?;
  let owner = js_ffi_owner(input_path, snapshot, namespace);
  let target = snapshot::parse_ffi_target(ffi)
    .ok()
    .flatten()
    .map(|target| target.as_str().to_owned());
  let (source_kind, source_file, modules, metadata_error) = match parse_js_source(ffi) {
    Ok(Some(source)) => {
      let (kind, file) = match source.source {
        JsFfiSource::Inline(_) => (Some("inline"), None),
        JsFfiSource::File { path } => (Some("file"), Some(path)),
      };
      (kind, file, source.modules.into_iter().collect(), None)
    }
    Ok(None) => (None, None, BTreeMap::new(), None),
    Err(error) => (None, None, BTreeMap::new(), Some(error)),
  };
  Some(JsFfiQueryInfo {
    target,
    owner_module: owner.as_ref().map(|source| source.module.clone()),
    owner_version: owner.as_ref().map(|source| source.version.clone()),
    module_root: owner.map(|source| source.root.canonicalize().unwrap_or(source.root).to_string_lossy().into_owned()),
    source_kind,
    source_file,
    modules,
    metadata_error,
  })
}

pub(super) fn render_js_ffi_info(info: &JsFfiQueryInfo, inline_source: Option<&str>) -> String {
  let mut out = String::new();
  let _ = writeln!(&mut out, "## JavaScript implementation\n");
  let _ = writeln!(&mut out, "- Target: `{}`", info.target.as_deref().unwrap_or("unknown"));
  let _ = writeln!(&mut out, "- Owner module: `{}`", info.owner_module.as_deref().unwrap_or("unknown"));
  let _ = writeln!(
    &mut out,
    "- Owner version: `{}`",
    info.owner_version.as_deref().unwrap_or("unknown")
  );
  if let Some(root) = &info.module_root {
    let _ = writeln!(&mut out, "- Module root: `{root}`");
  }
  if let Some(kind) = info.source_kind {
    let _ = writeln!(&mut out, "- Source kind: `{kind}`");
  }
  if let Some(file) = &info.source_file {
    let _ = writeln!(&mut out, "- Source file: `{file}` (relative to module root)");
  }
  if !info.modules.is_empty() {
    let _ = writeln!(&mut out, "- External modules:");
    for (alias, specifier) in &info.modules {
      let _ = writeln!(&mut out, "  - `{alias}` → `{specifier}`");
    }
  }
  if let Some(error) = &info.metadata_error {
    let _ = writeln!(&mut out, "- Metadata error: {error}");
  }
  let _ = writeln!(
    &mut out,
    "- Contract: the Fn schema is declared by the module author; it does not prove the JavaScript implementation."
  );
  if let Some(source) = inline_source {
    let _ = writeln!(&mut out, "\n### Inline JavaScript\n");
    out.push_str(&markdown_fenced_block("javascript", source));
  }
  out
}

pub(super) fn context_schema(annotation: &CalcitTypeAnnotation) -> Result<Option<String>, String> {
  match annotation {
    CalcitTypeAnnotation::Dynamic => Ok(None),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::Macro(_) => Ok(Some(format_query_schema(annotation, true).trim().to_owned())),
    _ => Ok(Some(format_type_query_annotation(annotation)?)),
  }
}

/// Like `context_schema`, but a written `Dynamic` stays visible.
fn definition_context_schema(schema: &Arc<CalcitTypeAnnotation>) -> Result<Option<String>, String> {
  match schema.as_ref() {
    CalcitTypeAnnotation::Dynamic if !snapshot::schema_annotation_is_missing(schema) => Ok(Some("Dynamic".to_owned())),
    annotation => context_schema(annotation),
  }
}

pub(super) fn context_features(annotation: &CalcitTypeAnnotation) -> Vec<String> {
  let mut features = match annotation {
    CalcitTypeAnnotation::Fn(fn_annot) => fn_annot
      .features
      .iter()
      .map(|feature| feature.ref_str().to_owned())
      .collect::<Vec<_>>(),
    CalcitTypeAnnotation::Macro(signature) => signature
      .features
      .iter()
      .map(|feature| feature.ref_str().to_owned())
      .collect::<Vec<_>>(),
    _ => vec![],
  };
  features.sort();
  features
}

fn build_context_code(node: &Cirru, max_chars: usize) -> Result<ContextCode, String> {
  let nodes = count_cirru_nodes(node);
  let rendered = match node {
    Cirru::Leaf(value) => value.to_string(),
    Cirru::List(_) => cirru_parser::format(std::slice::from_ref(node), true.into())
      .map_err(|error| format!("Failed to format definition code: {error}"))?,
  };
  let (cirru, truncated) = truncate_chars(rendered.trim(), max_chars);
  let tree = if !truncated && nodes <= 180 {
    Some(cirru_to_json(node))
  } else {
    None
  };
  Ok(ContextCode {
    root: "code",
    nodes,
    cirru,
    tree,
    truncated,
  })
}

pub(super) fn build_context_examples(
  examples: &[Cirru],
  limit: usize,
  budget: usize,
) -> Result<ContextCollection<ContextExample>, String> {
  let returned_count = examples.len().min(limit);
  let per_example_budget = budget
    .checked_div(returned_count)
    .map(|value| value.clamp(120, 1200))
    .unwrap_or_default();
  let mut items = Vec::with_capacity(returned_count);

  for (index, example) in examples.iter().take(returned_count).enumerate() {
    let nodes = count_cirru_nodes(example);
    let rendered = match example {
      Cirru::Leaf(value) => value.to_string(),
      Cirru::List(_) => cirru_parser::format(std::slice::from_ref(example), true.into())
        .map_err(|error| format!("Failed to format definition example {index}: {error}"))?,
    };
    let (cirru, truncated) = truncate_chars(rendered.trim(), per_example_budget);
    items.push(ContextExample {
      index,
      cirru,
      tree: if !truncated && nodes <= 100 {
        Some(cirru_to_json(example))
      } else {
        None
      },
      truncated,
    });
  }

  Ok(ContextCollection::new(examples.len(), items))
}

fn build_context_tests(tests: &[snapshot::TestEntry], limit: usize, budget: usize) -> Result<ContextCollection<ContextTest>, String> {
  let returned_count = tests.len().min(limit);
  let per_test_budget = budget
    .checked_div(returned_count)
    .map(|value| value.clamp(120, 1200))
    .unwrap_or_default();
  let mut items = Vec::with_capacity(returned_count);
  for test in tests.iter().take(returned_count) {
    let nodes = count_cirru_nodes(&test.code);
    let rendered = cirru_parser::format(std::slice::from_ref(&test.code), true.into())
      .map_err(|error| format!("Failed to format definition test `{}`: {error}", test.name))?;
    let (cirru, truncated) = truncate_chars(rendered.trim(), per_test_budget);
    let mut tags = test.tags.iter().map(|tag| tag.ref_str().to_owned()).collect::<Vec<_>>();
    tags.sort();
    items.push(ContextTest {
      name: test.name.clone(),
      tags,
      expect_trap: test.expect_trap.clone(),
      cirru,
      tree: if !truncated && nodes <= 100 {
        Some(cirru_to_json(&test.code))
      } else {
        None
      },
      truncated,
    });
  }
  Ok(ContextCollection::new(tests.len(), items))
}

/// Core macros and syntax such as `fn`, `let` and `if` appear in almost every
/// definition, so the default context leaves them out.
fn is_core_syntax_dependency(id: &str, source: &str) -> bool {
  if source != "core" {
    return false;
  }
  let Some(name) = id.strip_prefix(&format!("{}/", calcit_core::calcit::CORE_NS)) else {
    return false;
  };
  calcit_core::calcit::CalcitSyntax::is_valid(name)
    || program::lookup_def_code(calcit_core::calcit::CORE_NS, name).is_some_and(|code| {
      matches!(&code, Calcit::List(items) if matches!(
        items.first(),
        Some(Calcit::Syntax(calcit_core::calcit::CalcitSyntax::Defmacro, _))
      ) || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro"))
    })
}

fn collect_direct_dependencies(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
) -> Result<Vec<(String, String)>, String> {
  let mut analyzer = CallTreeAnalyzer::new(CallTreeConfig {
    include_core: true,
    max_depth: 1,
    show_unused: false,
    package_name: Some(snapshot.package.clone()),
    ns_prefix: None,
  });
  let result = analyzer.analyze(namespace, definition)?;
  let mut dependencies = result
    .tree
    .calls
    .into_iter()
    .map(|node| (node.fqn, node.source))
    .collect::<Vec<_>>();
  dependencies.sort();
  dependencies.dedup_by(|left, right| left.0 == right.0);
  Ok(dependencies)
}

fn context_usages(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
  include_deps: bool,
  limit: usize,
) -> Result<ContextCollection<ContextUsage>, String> {
  let mut usages = collect_usages_from_snapshot(snapshot, namespace, definition, true)?
    .into_iter()
    .filter_map(|(usage_ns, usage_def, _context, coords, area)| {
      let source = namespace_source(snapshot, &usage_ns);
      if !include_deps && source != "project" {
        return None;
      }
      Some(ContextUsage {
        id: format!("{usage_ns}/{usage_def}"),
        source,
        area: area.to_owned(),
        paths: coords.iter().map(|path| format!("{area}{}", format_path(path))).collect(),
      })
    })
    .collect::<Vec<_>>();
  usages.sort_by(|left, right| (&left.id, &left.area).cmp(&(&right.id, &right.area)));
  let total = usages.len();
  usages.truncate(limit);
  Ok(ContextCollection::new(total, usages))
}

fn context_docs(definition: &str, diagnostics: &mut Vec<ContextDiagnostic>) -> ContextCollection<ContextDocLink> {
  match crate::cli_handlers::docs::lookup_definition_docs(definition) {
    Ok(lookup) => {
      for (path, err) in lookup.unreadable_files {
        diagnostics.push(ContextDiagnostic {
          code: "I_CONTEXT_UNAVAILABLE".to_owned(),
          phase: "documentation",
          severity: "info",
          message: format!("Failed to read documentation file '{path}': {err}"),
          path: Some(path),
          intent: None,
          provenance: vec![],
        });
      }
      let total = lookup.links.len();
      let items = lookup
        .links
        .into_iter()
        .take(6)
        .map(|link| ContextDocLink {
          id: link.id,
          path: link.path,
          title: link.title,
          summary: link.summary,
        })
        .collect();
      ContextCollection::new(total, items)
    }
    Err(error) => {
      diagnostics.push(ContextDiagnostic {
        code: "I_CONTEXT_UNAVAILABLE".to_owned(),
        phase: "documentation",
        severity: "info",
        message: error.lines().next().unwrap_or(&error).to_owned(),
        path: None,
        intent: None,
        provenance: vec![],
      });
      ContextCollection::new(0, vec![])
    }
  }
}

/// Static methods of the receiver type for `query context`, leaving out the generic Fn methods unless `include_core`.
pub(super) fn context_methods(
  annotation: &CalcitTypeAnnotation,
  budget: usize,
  include_core: bool,
) -> Option<ContextCollection<ContextMethod>> {
  let mut methods = runner::preprocess::static_method_contracts(annotation)?;
  if !include_core {
    // Every function shares the generic Fn methods; they say nothing about this definition.
    methods.retain(|(descriptor, _)| !descriptor.origin.ends_with("/&core-fn-methods"));
  }
  let total = methods.len();
  let limit = (budget / 240).clamp(4, 80);
  let items = methods
    .into_iter()
    .take(limit)
    .map(|(method, contract)| context_method(method, contract))
    .collect::<Vec<_>>();
  Some(ContextCollection::new(total, items))
}

fn weak_type_diagnostics(entry: &snapshot::CodeEntry, budget: usize) -> Vec<ContextDiagnostic> {
  let Some(row) =
    crate::type_coverage::analyze_weak_types_entry("context", "target", entry, &crate::type_coverage::WeakTypeKind::all())
  else {
    return vec![];
  };

  let limit = (budget / 220).clamp(4, 24);
  let total = row.occurrences.len();
  let mut diagnostics = row
    .occurrences
    .into_iter()
    .take(limit)
    .map(|occurrence| {
      let intentional = matches!(
        occurrence.intent,
        crate::type_coverage::WeakTypeIntent::IntentionalJsFfi
          | crate::type_coverage::WeakTypeIntent::IntentionalMacroSyntax
          | crate::type_coverage::WeakTypeIntent::IntentionalTypeSlotDynamic
          | crate::type_coverage::WeakTypeIntent::IntentionalDecode
          | crate::type_coverage::WeakTypeIntent::IntentionalOpen
      );
      ContextDiagnostic {
        code: if intentional {
          "I_DYNAMIC_TYPE_INTENTIONAL".to_owned()
        } else {
          "W_DYNAMIC_TYPE_DEBT".to_owned()
        },
        phase: "static-analysis",
        severity: if intentional { "info" } else { "warning" },
        message: format!("{} ({})", occurrence.kind.as_str(), occurrence.detail),
        path: Some(occurrence.path),
        intent: Some(occurrence.intent.as_str().to_owned()),
        provenance: vec![],
      }
    })
    .collect::<Vec<_>>();
  if diagnostics.len() < total {
    diagnostics.push(ContextDiagnostic {
      code: "I_DIAGNOSTICS_TRUNCATED".to_owned(),
      phase: "static-analysis",
      severity: "info",
      message: format!(
        "{} additional weak-type diagnostic(s) omitted by the context budget",
        total - diagnostics.len()
      ),
      path: None,
      intent: None,
      provenance: vec![],
    });
  }
  diagnostics
}

/// Returns `true` when `context_methods` can resolve static methods on demand
/// without compiling the full `&init-builtin-impls!` table (e.g. functions only
/// need `&core-fn-impls`, and dynamic/macro/unit/nil values have no impl tables).
fn context_methods_needs_full_builtin_impls(annotation: &CalcitTypeAnnotation) -> bool {
  !matches!(
    annotation,
    CalcitTypeAnnotation::Fn(_)
      | CalcitTypeAnnotation::DynFn
      | CalcitTypeAnnotation::Macro(_)
      | CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::Unit
      | CalcitTypeAnnotation::Nil
  )
}

pub(super) fn build_regular_context(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
  entry: &snapshot::CodeEntry,
  opts: &QueryContextCommand,
) -> Result<SemanticQueryEnvelope<DefinitionContextData>, String> {
  let mut revision = snapshot::definition_revision(entry)?;
  let mut coverage = crate::type_coverage::analyze_code_entry(namespace, definition, entry);
  let intentional_ffi = context_features(entry.schema.as_ref()).iter().any(|feature| feature == "js-ffi");
  let mut diagnostics = weak_type_diagnostics(entry, opts.budget);
  if matches!(&entry.code, Cirru::Leaf(_)) {
    diagnostics.push(ContextDiagnostic {
      code: "I_CONTEXT_UNAVAILABLE".to_owned(),
      phase: "source",
      severity: "info",
      message: "definition has a leaf placeholder rather than a source body".to_owned(),
      path: Some("code".to_owned()),
      intent: None,
      provenance: vec![],
    });
  }
  if coverage.level == crate::type_coverage::CoverageLevel::None && !intentional_ffi {
    diagnostics.insert(
      0,
      ContextDiagnostic {
        code: "W_TYPE_COVERAGE_GAPS".to_owned(),
        phase: "static-analysis",
        severity: "warning",
        message: "definition has no trusted static type coverage".to_owned(),
        path: Some("schema".to_owned()),
        intent: None,
        provenance: vec![],
      },
    );
  }
  for issue in &coverage.schema_issues {
    diagnostics.push(ContextDiagnostic {
      code: "W_TYPE_COVERAGE_GAPS".to_owned(),
      phase: "static-analysis",
      severity: "warning",
      message: issue.clone(),
      path: Some("schema".to_owned()),
      intent: None,
      provenance: vec![],
    });
  }

  let needs_full_builtin_impls =
    snapshot::schema_annotation_is_missing(&entry.schema) || context_methods_needs_full_builtin_impls(entry.schema.as_ref());
  let metadata_ready = if needs_full_builtin_impls {
    prepare_program_for_type_query(snapshot)
  } else {
    prepare_program_code_data_for_query(snapshot)
  };
  let inferred_schema = if metadata_ready.is_ok() && snapshot::schema_annotation_is_missing(&entry.schema) {
    let warnings = RefCell::new(vec![]);
    let result = runner::preprocess::compile_source_def_for_snapshot(namespace, definition, &warnings, &CallStackList::default());
    diagnostics.extend(warnings.borrow().iter().map(warning_to_context_diagnostic));
    if let Err(error) = &result {
      diagnostics.push(ContextDiagnostic {
        code: error.code.clone().unwrap_or_else(|| "E_PREPROCESS".to_owned()),
        phase: "preprocess",
        severity: "error",
        message: error.msg.clone(),
        path: Some("code".to_owned()),
        intent: None,
        provenance: error.provenance.as_ref().clone(),
      });
    }
    if result.is_ok() && warnings.borrow().is_empty() {
      program::lookup_compiled_def(namespace, definition)
        .and_then(|compiled| runner::preprocess::infer_static_type_from_expr(&compiled.preprocessed_code))
        .filter(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::Fn(_)))
    } else {
      None
    }
  } else {
    None
  };
  if let Some(schema) = &inferred_schema {
    let mut effective = entry.clone();
    effective.schema = schema.clone();
    coverage = crate::type_coverage::analyze_code_entry(namespace, definition, &effective);
    diagnostics = weak_type_diagnostics(&effective, opts.budget);
    diagnostics.push(ContextDiagnostic {
      code: "I_SCHEMA_INFERRED".to_owned(),
      phase: "preprocess",
      severity: "info",
      message: "Function contract is proven by ordinary preprocessing; no root schema was written to source".to_owned(),
      path: Some("code".to_owned()),
      intent: None,
      provenance: vec![],
    });
    revision = semantic_revision(&[&revision, &format_type_query_annotation(schema)?]);
  }
  if let Err(error) = &metadata_ready {
    diagnostics.push(ContextDiagnostic {
      code: "W_STATIC_METADATA_UNAVAILABLE".to_owned(),
      phase: "preprocess",
      severity: "warning",
      message: error.clone(),
      path: None,
      intent: None,
      provenance: vec![],
    });
  }

  let dependencies = if metadata_ready.is_ok() {
    match collect_direct_dependencies(snapshot, namespace, definition) {
      Ok(items) => items,
      Err(error) => {
        diagnostics.push(ContextDiagnostic {
          code: "W_STATIC_METADATA_UNAVAILABLE".to_owned(),
          phase: "static-analysis",
          severity: "warning",
          message: error,
          path: Some("code".to_owned()),
          intent: None,
          provenance: vec![],
        });
        vec![]
      }
    }
  } else {
    vec![]
  };
  let dependencies = dependencies
    .into_iter()
    .filter(|(id, source)| opts.include_core || !is_core_syntax_dependency(id, source))
    .collect::<Vec<_>>();
  let dependency_total = dependencies.len();
  let dependency_items = dependencies
    .into_iter()
    .take(opts.dependency_limit)
    .map(|(id, source)| ContextDependency { id, source })
    .collect();

  let mut tags = entry.tags.iter().map(|tag| tag.ref_str().to_owned()).collect::<Vec<_>>();
  tags.sort();
  let doc_limit = (opts.budget / 6).clamp(160, 1200);
  let (doc, doc_truncated) = if entry.doc.trim().is_empty() {
    (None, false)
  } else {
    let (text, truncated) = truncate_chars(entry.doc.trim(), doc_limit);
    (Some(text), truncated)
  };
  let code = build_context_code(&entry.code, (opts.budget / 3).clamp(320, 2600))?;
  let examples = build_context_examples(&entry.examples, opts.example_limit, opts.budget / 4)?;
  let tests = build_context_tests(&entry.tests, opts.test_limit, opts.budget / 4)?;
  let usages = context_usages(snapshot, namespace, definition, opts.deps, opts.usage_limit)?;
  let id = format!("{namespace}/{definition}");
  let docs = context_docs(&id, &mut diagnostics);
  let effective_schema = inferred_schema.as_deref().unwrap_or_else(|| entry.schema.as_ref());
  let static_methods = if metadata_ready.is_ok() {
    context_methods(effective_schema, opts.budget / 3, opts.include_core)
  } else {
    None
  };

  let layer = runner::preprocess::classify_code_entry(namespace, definition, entry);
  let data = DefinitionContextData {
    id,
    uri: format!("calcit://definition/{namespace}/{definition}"),
    source: namespace_source(snapshot, namespace),
    kind: coverage.kind.as_str().to_owned(),
    layer: layer.as_str(),
    coverage: if intentional_ffi && coverage.level == crate::type_coverage::CoverageLevel::None {
      "intentional-dynamic"
    } else {
      coverage.level.as_str()
    }
    .to_owned(),
    doc,
    doc_truncated,
    tags,
    schema: definition_context_schema(&entry.schema)?,
    inferred_schema: inferred_schema.as_ref().map(|schema| context_schema(schema)).transpose()?.flatten(),
    runtime_arity: core_runtime_call_arity(namespace, definition, entry),
    failure: core_proc_failure(namespace, definition, entry),
    features: context_features(effective_schema),
    js_ffi: None,
    code,
    examples,
    tests,
    dependencies: ContextCollection::new(dependency_total, dependency_items),
    usages,
    docs,
    static_methods,
  };

  let mut next = vec![
    format!("calcit query schema {namespace}/{definition}"),
    format!("calcit docs search {definition}"),
  ];
  if data.code.truncated || data.code.tree.is_none() {
    next.push(format!("calcit query def {namespace}/{definition}"));
  }
  if data.examples.truncated {
    next.push(format!("calcit query def {namespace}/{definition} --only examples"));
  }
  if data.tests.truncated {
    next.push(format!("calcit query def {namespace}/{definition} --only tests"));
  }
  if data.usages.truncated {
    next.push(format!("calcit query usages {namespace}/{definition}"));
  }

  Ok(SemanticQueryEnvelope {
    schema_version: 1,
    command: "query.context",
    revision,
    data,
    diagnostics,
    next,
  })
}

pub(super) fn build_special_builtin_context(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
  meta: SpecialBuiltinQueryMeta,
  opts: &QueryContextCommand,
) -> Result<SemanticQueryEnvelope<DefinitionContextData>, String> {
  let schema = format_query_schema(meta.schema.as_ref(), true).trim().to_owned();
  let examples_fingerprint = meta
    .examples
    .iter()
    .map(|example| example.format_one_liner().unwrap_or_default())
    .collect::<Vec<_>>()
    .join("\n");
  let arity_fingerprint = meta.runtime_arity.map(render_runtime_call_arity).unwrap_or_default();
  let revision = semantic_revision(&[meta.doc, &schema, &examples_fingerprint, meta.cirru_note, &arity_fingerprint]);
  let tags = meta.semantic_tags.iter().map(|tag| (*tag).to_owned()).collect::<Vec<_>>();
  let intentional_ffi = meta.semantic_tags.contains(&"js-ffi");
  let (doc, doc_truncated) = truncate_chars(meta.doc, (opts.budget / 6).clamp(160, 1200));
  let usages = context_usages(snapshot, namespace, definition, opts.deps, opts.usage_limit)?;
  let examples = build_context_examples(&meta.examples, opts.example_limit, opts.budget / 4)?;
  let id = format!("{namespace}/{definition}");
  let mut diagnostics = vec![];
  let docs = context_docs(&id, &mut diagnostics);

  let metadata_ready = if context_methods_needs_full_builtin_impls(meta.schema.as_ref()) {
    prepare_program_for_type_query(snapshot).is_ok()
  } else {
    prepare_program_code_data_for_query(snapshot).is_ok()
  };
  let static_methods = if metadata_ready {
    context_methods(meta.schema.as_ref(), opts.budget / 3, opts.include_core)
  } else {
    None
  };
  let layer = runner::preprocess::classify_special_builtin(namespace, definition, meta.semantic_tags);
  let data = DefinitionContextData {
    id,
    uri: format!("calcit://definition/{namespace}/{definition}"),
    source: "core-builtin".to_owned(),
    kind: "proc".to_owned(),
    layer: layer.as_str(),
    coverage: if intentional_ffi { "intentional-dynamic" } else { "partial" }.to_owned(),
    doc: Some(doc),
    doc_truncated,
    tags: tags.clone(),
    schema: Some(schema),
    inferred_schema: None,
    runtime_arity: meta.runtime_arity,
    failure: None,
    features: tags,
    js_ffi: None,
    code: ContextCode {
      root: "code",
      nodes: 0,
      cirru: meta.cirru_note.to_owned(),
      tree: None,
      truncated: false,
    },
    examples,
    tests: ContextCollection::new(0, vec![]),
    dependencies: ContextCollection::new(0, vec![]),
    usages,
    docs,
    static_methods,
  };
  if intentional_ffi {
    diagnostics.insert(
      0,
      ContextDiagnostic {
        code: "I_DYNAMIC_TYPE_INTENTIONAL".to_owned(),
        phase: "static-analysis",
        severity: "info",
        message: "dynamic values are intentional at this JS FFI boundary".to_owned(),
        path: Some("schema".to_owned()),
        intent: Some("intentional-js-ffi".to_owned()),
        provenance: vec![],
      },
    );
  }

  Ok(SemanticQueryEnvelope {
    schema_version: 1,
    command: "query.context",
    revision,
    data,
    diagnostics,
    next: vec![
      format!("calcit query def {namespace}/{definition}"),
      format!("calcit query def {namespace}/{definition} --only examples"),
    ],
  })
}

pub(super) fn render_context_human(envelope: &SemanticQueryEnvelope<DefinitionContextData>) -> String {
  let data = &envelope.data;
  let mut out = String::new();
  let _ = writeln!(&mut out, "# Definition context `{}`\n", data.id);
  let _ = writeln!(&mut out, "- Resource: `{}`", data.uri);
  let _ = writeln!(&mut out, "- Revision: `{}`", envelope.revision);
  let _ = writeln!(&mut out, "- Source: `{}`", data.source);
  let _ = writeln!(&mut out, "- Kind: `{}`", data.kind);
  let _ = writeln!(&mut out, "- Layer: `{}`", data.layer);
  let _ = writeln!(&mut out, "- Type coverage: `{}`", data.coverage);
  if let Some(arity) = data.runtime_arity {
    let _ = writeln!(&mut out, "- Runtime Proc arity: `{}`", render_runtime_call_arity(arity));
  }
  if let Some(failure) = &data.failure {
    let _ = writeln!(&mut out, "- Failure: {}", render_proc_failure(failure));
  }
  if let Some(info) = &data.js_ffi {
    let _ = writeln!(&mut out, "- JavaScript FFI: `{}`", info.source_kind.unwrap_or("invalid"));
  }
  let _ = writeln!(
    &mut out,
    "- Tags: {}",
    if data.tags.is_empty() {
      "-".to_owned()
    } else {
      data.tags.iter().map(|tag| format!(":{tag}")).collect::<Vec<_>>().join(" ")
    }
  );
  let _ = writeln!(
    &mut out,
    "- Features: {}",
    if data.features.is_empty() {
      "-".to_owned()
    } else {
      data
        .features
        .iter()
        .map(|feature| format!(":{feature}"))
        .collect::<Vec<_>>()
        .join(" ")
    }
  );

  let _ = writeln!(&mut out, "\n## Documentation\n");
  if let Some(doc) = &data.doc {
    for line in doc.lines() {
      let _ = writeln!(&mut out, "> {line}");
    }
    if data.doc_truncated {
      let _ = writeln!(&mut out, "\n_Truncated._");
    }
  } else {
    let _ = writeln!(&mut out, "_No documentation._");
  }

  let _ = writeln!(&mut out, "\n## Schema\n");
  if let Some(schema) = &data.schema {
    out.push_str(&markdown_fenced_block("cirru", schema));
  } else {
    let _ = writeln!(&mut out, "_No explicit schema._");
  }
  if let Some(schema) = &data.inferred_schema {
    let _ = writeln!(&mut out, "\n## Inferred schema\n\n_Compiler evidence; not written to source._\n");
    out.push_str(&markdown_fenced_block("cirru", schema));
  }

  if let Some(info) = &data.js_ffi {
    let _ = writeln!(&mut out);
    out.push_str(&render_js_ffi_info(info, None));
  }

  let _ = writeln!(
    &mut out,
    "\n## Code preview\n\n- Nodes: {}{}\n",
    data.code.nodes,
    if data.code.truncated { " (truncated)" } else { "" }
  );
  out.push_str(&markdown_fenced_block("cirru", &data.code.cirru));

  let _ = writeln!(
    &mut out,
    "\n## Examples\n\nReturned {}/{}{}.",
    data.examples.returned,
    data.examples.total,
    if data.examples.truncated { " (truncated)" } else { "" }
  );
  for example in &data.examples.items {
    let _ = writeln!(
      &mut out,
      "\n### Example {}{}\n",
      example.index,
      if example.truncated { " (truncated)" } else { "" }
    );
    out.push_str(&markdown_fenced_block("cirru", &example.cirru));
  }

  let _ = writeln!(
    &mut out,
    "\n## Tests\n\nReturned {}/{}{}.",
    data.tests.returned,
    data.tests.total,
    if data.tests.truncated { " (truncated)" } else { "" }
  );
  for test in &data.tests.items {
    let tags = if test.tags.is_empty() {
      String::new()
    } else {
      format!(" [{}]", test.tags.iter().map(|tag| format!(":{tag}")).collect::<Vec<_>>().join(" "))
    };
    let _ = writeln!(
      &mut out,
      "\n### Test `{}`{}{}\n",
      test.name,
      tags,
      if test.truncated { " (truncated)" } else { "" }
    );
    out.push_str(&markdown_fenced_block("cirru", &test.cirru));
  }

  let _ = writeln!(
    &mut out,
    "\n## Direct dependencies\n\nReturned {}/{}{}.",
    data.dependencies.returned,
    data.dependencies.total,
    if data.dependencies.truncated { " (truncated)" } else { "" }
  );
  for dependency in &data.dependencies.items {
    let _ = writeln!(&mut out, "- `{}` [{}]", dependency.id, dependency.source);
  }

  let _ = writeln!(
    &mut out,
    "\n## Usages\n\nReturned {}/{}{}.",
    data.usages.returned,
    data.usages.total,
    if data.usages.truncated { " (truncated)" } else { "" }
  );
  for usage in &data.usages.items {
    let paths = if usage.paths.is_empty() {
      "-".to_owned()
    } else {
      usage.paths.join(", ")
    };
    let _ = writeln!(&mut out, "- `{}` [{}:{}] @ `{}`", usage.id, usage.source, usage.area, paths);
  }

  let _ = writeln!(
    &mut out,
    "\n## Related docs\n\nReturned {}/{}{}.",
    data.docs.returned,
    data.docs.total,
    if data.docs.truncated { " (truncated)" } else { "" }
  );
  for doc in &data.docs.items {
    let title = doc.title.as_deref().unwrap_or("untitled");
    let summary = doc.summary.as_deref().map(|summary| format!(" — {summary}")).unwrap_or_default();
    let _ = writeln!(&mut out, "- `{}`: {} (`{}`){}", doc.id, title, doc.path, summary);
  }

  let _ = writeln!(&mut out, "\n## Static methods\n");
  match &data.static_methods {
    Some(methods) => {
      let _ = writeln!(
        &mut out,
        "Returned {}/{}{}.",
        methods.returned,
        methods.total,
        if methods.truncated { " (truncated)" } else { "" }
      );
      for method in &methods.items {
        let _ = writeln!(&mut out, "{}", render_context_method(method));
      }
    }
    None => {
      let _ = writeln!(&mut out, "_Unknown._");
    }
  }

  let _ = writeln!(&mut out, "\n## Diagnostics\n\nCount: {}.", envelope.diagnostics.len());
  for diagnostic in &envelope.diagnostics {
    let location = diagnostic.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
    let intent = diagnostic
      .intent
      .as_deref()
      .map(|intent| format!(" [{intent}]"))
      .unwrap_or_default();
    let _ = writeln!(
      &mut out,
      "- **{}** `{}`{}{}: {}",
      diagnostic.severity, diagnostic.code, intent, location, diagnostic.message
    );
  }

  if !envelope.next.is_empty() {
    let _ = writeln!(&mut out, "\n## Next\n");
    for command in &envelope.next {
      let _ = writeln!(&mut out, "- `{command}`");
    }
  }
  out
}

pub(super) fn handle_context(input_path: &str, opts: &QueryContextCommand, selected_entry: Option<&str>) -> Result<(), String> {
  if opts.budget < 512 {
    return Err("Context budget must be at least 512 characters".to_owned());
  }
  let format = parse_query_render_format(&opts.format)?;
  let (namespace, requested_definition) = parse_target(&opts.target)?;
  let snapshot = load_snapshot_for_context(input_path, namespace, selected_entry, opts.deps)?;
  let file = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace `{namespace}` not found"))?;

  let mut envelope = if !file.defs.contains_key(requested_definition) {
    if let Some(meta) = lookup_special_builtin_query_meta(namespace, requested_definition)? {
      build_special_builtin_context(&snapshot, namespace, requested_definition, meta, opts)?
    } else {
      let lookup = resolve_definition_lookup(namespace, requested_definition, file.defs.keys().map(|name| name.as_str()), true)?;
      if let Some(warning) = lookup.warning.as_deref() {
        print_cli_warning_block(warning);
      }
      let entry = file.defs.get(&lookup.resolved).expect("resolved definition exists");
      build_regular_context(&snapshot, namespace, &lookup.resolved, entry, opts)?
    }
  } else {
    let entry = file.defs.get(requested_definition).expect("checked definition exists");
    build_regular_context(&snapshot, namespace, requested_definition, entry, opts)?
  };

  if let Some((_, definition)) = envelope.data.id.split_once('/')
    && let Some(entry) = file.defs.get(definition)
    && let Some(ffi) = &entry.ffi
  {
    envelope.data.js_ffi = js_ffi_query_info(input_path, &snapshot, namespace, ffi);
    if envelope.data.js_ffi.is_some() {
      let command = format!("calcit query def {namespace}/{definition}");
      if !envelope.next.contains(&command) {
        envelope.next.push(command);
      }
    }
  }

  match format {
    QueryRenderFormat::Human => print!("{}", render_context_human(&envelope)),
    QueryRenderFormat::Edn | QueryRenderFormat::Json => emit_query_structured(&envelope, format, "context query result")?,
  }
  Ok(())
}
