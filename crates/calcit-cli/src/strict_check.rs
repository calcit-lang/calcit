use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::call_tree::{CallTreeAnalyzer, CallTreeConfig, CallTreeNode};
use calcit_core::ProgramEntries;
use calcit_core::calcit::{CalcitErr, CalcitTypeAnnotation, LocatedWarning};
use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner;
use calcit_core::snapshot::{self, FeaturePolicy, SnapshotTarget};
use serde::Serialize;

use crate::cli_handlers::{StructuredOutputFormat, format_json_value_as_edn};

type DefinitionGraph = BTreeMap<String, BTreeSet<String>>;

#[derive(Debug, Clone, Serialize)]
struct CheckDiagnostic {
  severity: &'static str,
  code: Option<String>,
  message: String,
  definition: String,
  path: Vec<u16>,
  hint: Option<String>,
  expected: Option<String>,
  actual: Option<String>,
  provenance: Vec<calcit_core::calcit::CalcitErrProvenance>,
}

#[derive(Debug, Clone, Serialize)]
struct DefinitionResult {
  definition: String,
  status: &'static str,
  blocked_by: Vec<String>,
  diagnostics: Vec<CheckDiagnostic>,
}

#[derive(Debug, Clone, Serialize)]
struct CheckSummary {
  total: usize,
  passed: usize,
  failed: usize,
  blocked: usize,
  cascaded: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct RootCauseLocation {
  definition: String,
  path: Vec<u16>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct RootCauseGroup {
  code: Option<String>,
  message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  hint: Option<String>,
  count: usize,
  locations: Vec<RootCauseLocation>,
}

#[derive(Debug, Clone, Serialize)]
struct CheckData {
  status: &'static str,
  /// `reachable` (entry closure) or `all-defs` (entry closure plus all project definitions)
  scope: &'static str,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  root_cause_only: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  suppressed_downstream: Option<usize>,
  entries: Vec<String>,
  summary: CheckSummary,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  root_cause_groups: Vec<RootCauseGroup>,
  definitions: Vec<DefinitionResult>,
  /// Non-failing diagnostics such as `W_OPEN_FAMILY`; they never change `status`.
  advisories: Vec<CheckDiagnostic>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct CompactCheckDiagnostic {
  severity: &'static str,
  code: Option<String>,
  message: String,
  /// Present only when the offending expression belongs to another definition (or an advisory).
  #[serde(skip_serializing_if = "Option::is_none")]
  definition: Option<String>,
  path: Vec<u16>,
  #[serde(skip_serializing_if = "Option::is_none")]
  hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct CompactDefinitionResult {
  definition: String,
  status: &'static str,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  blocked_by: Vec<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  diagnostics: Vec<CompactCheckDiagnostic>,
}

#[derive(Debug, Clone, Serialize)]
struct CompactCheckData {
  status: &'static str,
  scope: &'static str,
  summary_only: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  failures_only: bool,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  root_cause_only: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  suppressed_downstream: Option<usize>,
  entries: Vec<String>,
  summary: CheckSummary,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  root_cause_groups: Vec<RootCauseGroup>,
  definitions: Vec<CompactDefinitionResult>,
  advisories: Vec<CompactCheckDiagnostic>,
}

fn collect_graph(node: &CallTreeNode, graph: &mut DefinitionGraph) {
  let dependencies = graph.entry(node.fqn.clone()).or_default();
  for child in &node.calls {
    dependencies.insert(child.fqn.clone());
  }
  for child in &node.calls {
    collect_graph(child, graph);
  }
}

fn finish_definition(definition: &str, graph: &DefinitionGraph, visited: &mut HashSet<String>, finished: &mut Vec<String>) {
  if !visited.insert(definition.to_owned()) {
    return;
  }
  if let Some(dependencies) = graph.get(definition) {
    for dependency in dependencies {
      finish_definition(dependency, graph, visited, finished);
    }
  }
  finished.push(definition.to_owned());
}

fn collect_reverse_component(definition: &str, reverse: &DefinitionGraph, visited: &mut HashSet<String>, component: &mut Vec<String>) {
  if !visited.insert(definition.to_owned()) {
    return;
  }
  component.push(definition.to_owned());
  if let Some(dependents) = reverse.get(definition) {
    for dependent in dependents {
      collect_reverse_component(dependent, reverse, visited, component);
    }
  }
}

fn visit_component(component: usize, dependencies: &[BTreeSet<usize>], visited: &mut HashSet<usize>, ordered: &mut Vec<usize>) {
  if !visited.insert(component) {
    return;
  }
  for dependency in &dependencies[component] {
    visit_component(*dependency, dependencies, visited, ordered);
  }
  ordered.push(component);
}

fn strongly_connected_components(graph: &DefinitionGraph) -> Vec<Vec<String>> {
  let mut nodes = BTreeSet::new();
  for (definition, dependencies) in graph {
    nodes.insert(definition.clone());
    nodes.extend(dependencies.iter().cloned());
  }

  let mut finished = Vec::new();
  let mut visited = HashSet::new();
  for definition in &nodes {
    finish_definition(definition, graph, &mut visited, &mut finished);
  }

  let mut reverse = DefinitionGraph::new();
  for definition in &nodes {
    reverse.entry(definition.clone()).or_default();
  }
  for (definition, dependencies) in graph {
    for dependency in dependencies {
      reverse.entry(dependency.clone()).or_default().insert(definition.clone());
    }
  }

  let mut components = Vec::new();
  visited.clear();
  for definition in finished.iter().rev() {
    if visited.contains(definition) {
      continue;
    }
    let mut component = Vec::new();
    collect_reverse_component(definition, &reverse, &mut visited, &mut component);
    component.sort();
    components.push(component);
  }
  components.sort_by(|a, b| a[0].cmp(&b[0]));

  let component_by_definition = components
    .iter()
    .enumerate()
    .flat_map(|(index, component)| component.iter().map(move |definition| (definition.clone(), index)))
    .collect::<BTreeMap<_, _>>();
  let mut dependencies = vec![BTreeSet::new(); components.len()];
  for (definition, definition_dependencies) in graph {
    let component = component_by_definition[definition];
    for dependency in definition_dependencies {
      let dependency_component = component_by_definition[dependency];
      if component != dependency_component {
        dependencies[component].insert(dependency_component);
      }
    }
  }

  let mut ordered = Vec::new();
  let mut visited_components = HashSet::new();
  for component in 0..components.len() {
    visit_component(component, &dependencies, &mut visited_components, &mut ordered);
  }
  ordered.into_iter().map(|index| components[index].clone()).collect()
}

/// Per-entry runtime/checking context captured from the Snapshot.
#[derive(Debug, Clone)]
struct EntryCheckContext {
  name: String,
  init_fn: String,
  reload_fn: String,
  init_ns: String,
  init_def: String,
  reload_ns: String,
  reload_def: String,
  mode: snapshot::SnapshotRunMode,
  target: Option<SnapshotTarget>,
  type_slots: HashMap<String, String>,
  feature_policy: HashMap<String, FeaturePolicy>,
}

#[derive(Default)]
pub(crate) struct NonJsReachability {
  pub all_non_js: HashSet<String>,
  pub by_entry: HashMap<String, HashSet<String>>,
}

/// Extra roots for the all-definitions scope: every definition of the project namespaces.
/// Dependencies and core are never roots; they are only checked when a root reaches them.
pub struct AllDefsScope {
  /// `(namespace, definition)` roots, sorted so the sequence never depends on Snapshot or HashSet order.
  roots: Vec<(String, String)>,
  /// Project namespaces owned by this snapshot (used for namespace-level entry ownership).
  project_namespaces: HashSet<String>,
  /// Core builtin placeholders have no Calcit body to preprocess; they are excluded like `--check-only --ns` does.
  intrinsics: HashSet<String>,
  /// All entries in the snapshot, starting with the selected entry, so multi-target
  /// projects check each entry's closure and unwired definitions under their true target (#2917).
  entry_contexts: Vec<EntryCheckContext>,
  /// Declared `:ffi :target` metadata across all loaded definitions (project + dependencies).
  declared_targets: HashMap<String, SnapshotTarget>,
  /// Definitions transitively reachable from any non-JS entry in the snapshot (#3260),
  /// or `None` when a non-JS entry could not be completely resolved so isolation is declined.
  non_js_reachability: Option<NonJsReachability>,
}

impl AllDefsScope {
  pub fn from_snapshot(
    snapshot: &snapshot::Snapshot,
    project_namespaces: &HashSet<String>,
    selected_entries: &ProgramEntries,
  ) -> Result<Self, String> {
    let mut roots = Vec::new();
    let mut intrinsics = HashSet::new();
    for ns in project_namespaces {
      let Some(file) = snapshot.files.get(ns) else {
        continue;
      };
      for (def, entry) in &file.defs {
        if crate::public_api_check::is_core_runtime_intrinsic(ns, def, entry) {
          intrinsics.insert(format!("{ns}/{def}"));
        } else {
          roots.push((ns.clone(), def.clone()));
        }
      }
    }
    roots.sort();

    let mut declared_targets = HashMap::new();
    for (ns, file) in &snapshot.files {
      for (def, entry) in &file.defs {
        if let Some(ffi) = &entry.ffi
          && let Ok(Some(target)) = snapshot::parse_ffi_target(ffi)
        {
          declared_targets.insert(format!("{ns}/{def}"), target);
        }
      }
    }

    let selected_name = snapshot.active_entry_name();
    let mut entry_names = snapshot.entries.keys().cloned().collect::<Vec<_>>();
    entry_names.sort_by_key(|name| (name != selected_name, name != snapshot::DEFAULT_ENTRY_NAME, name.clone()));

    let mut entry_contexts = Vec::with_capacity(entry_names.len());
    for name in entry_names {
      let entry = &snapshot.entries[&name];
      let mut feature_policy = entry.feature_policy.clone();
      feature_policy.entry("js-ffi".to_owned()).or_insert(FeaturePolicy::Error);
      let (init_fn, reload_fn, init_ns, init_def, reload_ns, reload_def) = if name == selected_name {
        (
          selected_entries.init_fn.to_string(),
          selected_entries.reload_fn.to_string(),
          selected_entries.init_ns.to_string(),
          selected_entries.init_def.to_string(),
          selected_entries.reload_ns.to_string(),
          selected_entries.reload_def.to_string(),
        )
      } else {
        let (init_ns, init_def) = calcit_core::util::string::extract_ns_def(&entry.init_fn)?;
        let (reload_ns, reload_def) = calcit_core::util::string::extract_ns_def(&entry.reload_fn)?;
        (
          entry.init_fn.clone(),
          entry.reload_fn.clone(),
          init_ns,
          init_def,
          reload_ns,
          reload_def,
        )
      };
      entry_contexts.push(EntryCheckContext {
        name,
        init_fn,
        reload_fn,
        init_ns,
        init_def,
        reload_ns,
        reload_def,
        mode: entry.mode,
        target: entry.target,
        type_slots: entry.type_slots.clone(),
        feature_policy,
      });
    }

    let include_core = roots.iter().any(|(ns, _)| calcit_core::calcit::is_bundled_core_ns(ns));
    let non_js_reachability = collect_non_js_reachable_definitions(
      snapshot,
      NonJsReachabilityOptions {
        selected_entries: Some(selected_entries),
        base_dir: None,
        include_core,
        intrinsics: Some(&intrinsics),
      },
    )?;

    Ok(AllDefsScope {
      roots,
      project_namespaces: project_namespaces.clone(),
      intrinsics,
      entry_contexts,
      declared_targets,
      non_js_reachability,
    })
  }

  fn has_multiple_targets(&self) -> bool {
    let mut targets = Vec::new();
    for ctx in &self.entry_contexts {
      if let Some(target) = ctx.target {
        push_unique_target(&mut targets, target);
      }
    }
    targets.len() >= 2
  }
}

/// Restores global entry target, feature policy, and type slots when leaving
/// multi-entry checking.
struct EntryContextGuard {
  target: Option<SnapshotTarget>,
  feature_policy: HashMap<String, FeaturePolicy>,
  type_slots: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
}

impl EntryContextGuard {
  fn capture(initial_feature_policy: &HashMap<String, FeaturePolicy>) -> Self {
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

pub(crate) fn is_js_target(target: Option<SnapshotTarget>) -> bool {
  matches!(target, Some(SnapshotTarget::Browser | SnapshotTarget::Node))
}

pub(crate) fn is_non_js_entry(target: Option<SnapshotTarget>, mode: snapshot::SnapshotRunMode) -> bool {
  match target {
    Some(SnapshotTarget::Browser | SnapshotTarget::Node) => false,
    Some(SnapshotTarget::Native | SnapshotTarget::Wasm) => true,
    None => mode != snapshot::SnapshotRunMode::Js,
  }
}

pub(crate) fn schema_declares_js_ffi_feature(schema: &CalcitTypeAnnotation) -> bool {
  match schema {
    CalcitTypeAnnotation::Fn(fn_annot) => fn_annot.features.iter().any(|tag| tag.ref_str() == "js-ffi"),
    CalcitTypeAnnotation::Macro(signature) => signature.features.iter().any(|tag| tag.ref_str() == "js-ffi"),
    _ => schema
      .resolve_to_fn()
      .is_some_and(|fn_annot| fn_annot.features.iter().any(|tag| tag.ref_str() == "js-ffi")),
  }
}

pub(crate) fn is_isolated_js_ffi_definition(fqn: &str, non_js_reachable: &HashSet<String>) -> bool {
  if runner::preprocess::static_core_mode() || is_js_target(program::active_entry_target()) || non_js_reachable.contains(fqn) {
    return false;
  }
  let Some((ns, def)) = fqn.split_once('/') else {
    return false;
  };
  let schema = program::lookup_def_schema(ns, def);
  schema_declares_js_ffi_feature(schema.as_ref())
}

pub(crate) struct NonJsReachabilityOptions<'a> {
  pub selected_entries: Option<&'a ProgramEntries>,
  pub base_dir: Option<&'a std::path::Path>,
  pub include_core: bool,
  pub intrinsics: Option<&'a HashSet<String>>,
}

struct AdvisoryRestoreGuard(Vec<LocatedWarning>);

impl AdvisoryRestoreGuard {
  fn capture() -> Self {
    Self(runner::preprocess::take_advisories())
  }
}

impl Drop for AdvisoryRestoreGuard {
  fn drop(&mut self) {
    let _ = runner::preprocess::take_advisories();
    for advisory in std::mem::take(&mut self.0) {
      runner::preprocess::push_advisory(advisory);
    }
  }
}

struct ProgramCodeOverlayGuard(program::ProgramCodeData);

impl Drop for ProgramCodeOverlayGuard {
  fn drop(&mut self) {
    if let Ok(mut prgm) = program::PROGRAM_CODE_DATA.write() {
      *prgm = std::mem::take(&mut self.0);
    }
  }
}

/// Collect all definitions transitively reachable (with lexical scoping and macro
/// expansion) from each non-JS entry in `snapshot`. Returns `Ok(None)` when any non-JS
/// entry's modules, root definitions, or preprocessing scan cannot complete cleanly, so
/// callers conservatively decline JS FFI isolation (#3260).
pub(crate) fn collect_non_js_reachable_definitions(
  snapshot: &snapshot::Snapshot,
  opts: NonJsReachabilityOptions<'_>,
) -> Result<Option<NonJsReachability>, String> {
  if runner::preprocess::static_core_mode() {
    return Ok(Some(NonJsReachability::default()));
  }
  let has_any_js_ffi_schema = snapshot
    .files
    .values()
    .flat_map(|file| file.defs.values())
    .any(|entry| schema_declares_js_ffi_feature(entry.schema.as_ref()));
  if !has_any_js_ffi_schema {
    return Ok(Some(NonJsReachability::default()));
  }

  let selected_name = snapshot.active_entry_name();
  let active_modules: HashSet<&str> = snapshot
    .active_entry()
    .map(|entry| entry.modules.iter().map(String::as_str).collect())
    .unwrap_or_default();

  let mut entry_names = snapshot.entries.keys().cloned().collect::<Vec<_>>();
  entry_names.sort();

  struct NonJsEntrySpec {
    name: String,
    target: Option<SnapshotTarget>,
    type_slots: HashMap<String, String>,
    feature_policy: HashMap<String, FeaturePolicy>,
    init_pair: (String, String),
    reload_pair: (String, String),
  }

  let mut non_js_entries = Vec::new();
  let mut extra_module_paths = Vec::<String>::new();

  for name in entry_names {
    let entry = &snapshot.entries[&name];
    if !is_non_js_entry(entry.target, entry.mode) {
      continue;
    }
    let (init_pair, reload_pair) = if let Some(selected) = opts.selected_entries.filter(|_| name == selected_name) {
      (
        (selected.init_ns.to_string(), selected.init_def.to_string()),
        (selected.reload_ns.to_string(), selected.reload_def.to_string()),
      )
    } else {
      let Ok(init_pair) = calcit_core::util::string::extract_ns_def(&entry.init_fn) else {
        return Ok(None);
      };
      let Ok(reload_pair) = calcit_core::util::string::extract_ns_def(&entry.reload_fn) else {
        return Ok(None);
      };
      (init_pair, reload_pair)
    };
    for module_path in &entry.modules {
      if !active_modules.contains(module_path.as_str()) && !extra_module_paths.contains(module_path) {
        extra_module_paths.push(module_path.clone());
      }
    }
    let mut feature_policy = entry.feature_policy.clone();
    feature_policy.entry("js-ffi".to_owned()).or_insert(FeaturePolicy::Error);
    non_js_entries.push(NonJsEntrySpec {
      name,
      target: entry.target,
      type_slots: entry.type_slots.clone(),
      feature_policy,
      init_pair,
      reload_pair,
    });
  }

  if non_js_entries.is_empty() {
    return Ok(Some(NonJsReachability::default()));
  }

  let _advisory_guard = AdvisoryRestoreGuard::capture();
  let _silence = crate::ProgramOutputGuard::new(false, true);
  let initial_policy = snapshot
    .active_entry()
    .map(|entry| entry.feature_policy.clone())
    .unwrap_or_default();
  let _entry_guard = EntryContextGuard::capture(&initial_policy);

  let mut _program_overlay: Option<ProgramCodeOverlayGuard> = None;
  if !extra_module_paths.is_empty()
    && let Some(base_dir) = opts.base_dir
  {
    let module_folder = calcit_core::project_module_folder(base_dir);
    let mut temp_snapshot = snapshot.clone();
    for module_path in &extra_module_paths {
      let Ok(loaded) = crate::cli_handlers::load_module_with_sources_silent(module_path, base_dir, &module_folder) else {
        return Ok(None);
      };
      if calcit_core::merge_project_module_files(&mut temp_snapshot, &loaded.snapshot, module_path).is_err() {
        return Ok(None);
      }
    }
    let Ok(new_data) = program::extract_program_data_silent(&temp_snapshot) else {
      return Ok(None);
    };
    let previous = {
      let mut prgm = program::PROGRAM_CODE_DATA.write().map_err(|e| format!("open program data: {e}"))?;
      std::mem::replace(&mut *prgm, new_data)
    };
    _program_overlay = Some(ProgramCodeOverlayGuard(previous));
  }

  for spec in &non_js_entries {
    for (ns, def) in [&spec.init_pair, &spec.reload_pair] {
      if !program::has_def_code(ns, def) {
        return Ok(None);
      }
    }
  }

  let mut all_non_js = HashSet::new();
  let mut by_entry = HashMap::new();

  // Preprocess each non-JS entry inside a restored checkpoint so lexical shadowing
  // is respected and macro-expanded dependencies are recorded per entry (#3260).
  // If any non-JS entry fails preprocessing, abort with `Ok(None)` rather than
  // trusting a partial reachability set.
  for spec in &non_js_entries {
    program::configure_entry_target(spec.target);
    program::configure_entry_feature_policy(&spec.feature_policy);
    if calcit_core::calcit::configure_entry_type_slots(&spec.type_slots).is_err() {
      return Ok(None);
    }
    let mut scan_failed = false;
    let (post_macro, visited) = runner::preprocess::with_restored_compiled_program(|| {
      let builtin_warnings = RefCell::new(Vec::new());
      if runner::preprocess::ensure_ns_def_compiled(
        calcit_core::calcit::CORE_NS,
        calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
        &builtin_warnings,
        &CallStackList::default(),
      )
      .is_err()
      {
        scan_failed = true;
        return (HashSet::new(), HashSet::new());
      }
      let mut post_macro_defs = HashSet::new();
      let ((), visited) = runner::preprocess::with_visited_defs_trace(|| {
        for (ns, def) in [&spec.init_pair, &spec.reload_pair] {
          let warnings = RefCell::new(Vec::new());
          if runner::preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default()).is_err() {
            scan_failed = true;
            break;
          }
          record_compiled_reachability(ns, def, &mut post_macro_defs);
        }
      });
      if !scan_failed {
        for fqn in &visited {
          if let Some((v_ns, v_def)) = fqn.split_once('/') {
            record_compiled_reachability(v_ns, v_def, &mut post_macro_defs);
          }
        }
      }
      (post_macro_defs, visited)
    });
    if scan_failed {
      return Ok(None);
    }

    let mut entry_set = HashSet::new();
    let root_fqns = [
      format!("{}/{}", spec.init_pair.0, spec.init_pair.1),
      format!("{}/{}", spec.reload_pair.0, spec.reload_pair.1),
    ];
    for fqn in root_fqns.into_iter().chain(visited).chain(post_macro) {
      if opts.intrinsics.is_some_and(|intrinsics| intrinsics.contains(&fqn)) {
        continue;
      }
      if !opts.include_core
        && let Some((ns, _)) = fqn.rsplit_once('/')
        && calcit_core::calcit::is_bundled_core_ns(ns)
      {
        continue;
      }
      entry_set.insert(fqn);
    }
    all_non_js.extend(entry_set.iter().cloned());
    by_entry.insert(spec.name.clone(), entry_set);
  }

  Ok(Some(NonJsReachability { all_non_js, by_entry }))
}

pub(crate) fn collect_isolated_fallback_js_targets(
  snapshot: &snapshot::Snapshot,
  non_js_reachable: &HashSet<String>,
) -> Result<HashMap<String, SnapshotTarget>, String> {
  let mut declared_targets = HashMap::new();
  let mut has_node_target = false;
  let mut candidate_roots = Vec::new();
  for (ns, file) in &snapshot.files {
    for (def, entry) in &file.defs {
      let fqn = format!("{ns}/{def}");
      let own_target = entry.ffi.as_ref().and_then(|ffi| snapshot::parse_ffi_target(ffi).ok().flatten());
      if let Some(target) = own_target {
        if target == SnapshotTarget::Node {
          has_node_target = true;
        }
        declared_targets.insert(fqn, target);
      } else if !non_js_reachable.contains(&fqn) && schema_declares_js_ffi_feature(entry.schema.as_ref()) {
        candidate_roots.push((ns.clone(), def.clone()));
      }
    }
  }
  if !has_node_target || candidate_roots.is_empty() {
    return Ok(HashMap::new());
  }
  let include_core = candidate_roots.iter().any(|(ns, _)| calcit_core::calcit::is_bundled_core_ns(ns));
  let (graph, _) = build_graph_for_roots(&candidate_roots, include_core, None)?;
  let mut fallback_targets = HashMap::new();
  for (ns, def) in candidate_roots {
    let fqn = format!("{ns}/{def}");
    if let Some(target) = single_referenced_js_target(&fqn, &graph, Some(&declared_targets)) {
      fallback_targets.insert(fqn, target);
    }
  }
  Ok(fallback_targets)
}

fn resolve_type_ref_fqn(current_ns: &str, raw_name: &str) -> String {
  let trimmed = raw_name.trim_start_matches('\'').trim_start_matches(':');
  if let Some((prefix, def)) = trimmed.rsplit_once('/') {
    if let Some(resolved_ns) = program::lookup_ns_target_in_import(current_ns, prefix) {
      format!("{resolved_ns}/{def}")
    } else {
      format!("{prefix}/{def}")
    }
  } else if let Some((target_ns, target_def)) = program::lookup_refer_target_in_import(current_ns, trimmed) {
    format!("{target_ns}/{target_def}")
  } else {
    format!("{current_ns}/{trimmed}")
  }
}

fn push_unique_target(targets: &mut Vec<SnapshotTarget>, target: SnapshotTarget) {
  if !targets.contains(&target) {
    targets.push(target);
  }
}

fn collect_schema_declared_targets(
  current_ns: &str,
  annotation: &CalcitTypeAnnotation,
  declared_targets: &HashMap<String, SnapshotTarget>,
  out: &mut Vec<SnapshotTarget>,
) {
  match annotation {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let fqn = resolve_type_ref_fqn(current_ns, name);
      if let Some(&target) = declared_targets.get(&fqn) {
        push_unique_target(out, target);
      }
      for arg in args.iter() {
        collect_schema_declared_targets(current_ns, arg, declared_targets, out);
      }
    }
    CalcitTypeAnnotation::DynTrait(trait_def) => {
      if let Some(def_ref) = trait_def.definition_ref.as_deref()
        && let Some(&target) = declared_targets.get(def_ref)
      {
        push_unique_target(out, target);
      }
    }
    CalcitTypeAnnotation::TraitSet(traits) => {
      for trait_def in traits.iter() {
        if let Some(def_ref) = trait_def.definition_ref.as_deref()
          && let Some(&target) = declared_targets.get(def_ref)
        {
          push_unique_target(out, target);
        }
      }
    }
    CalcitTypeAnnotation::Fn(fn_annot) => {
      for arg in &fn_annot.arg_types {
        collect_schema_declared_targets(current_ns, arg, declared_targets, out);
      }
      if let Some(rest) = &fn_annot.rest_type {
        collect_schema_declared_targets(current_ns, rest, declared_targets, out);
      }
      collect_schema_declared_targets(current_ns, &fn_annot.return_type, declared_targets, out);
    }
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner) => {
      collect_schema_declared_targets(current_ns, inner, declared_targets, out);
    }
    CalcitTypeAnnotation::Map(k, v) => {
      collect_schema_declared_targets(current_ns, k, declared_targets, out);
      collect_schema_declared_targets(current_ns, v, declared_targets, out);
    }
    CalcitTypeAnnotation::Tuple(items) => {
      for item in items.iter() {
        collect_schema_declared_targets(current_ns, item, declared_targets, out);
      }
    }
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) => {
      for arg in args.iter() {
        collect_schema_declared_targets(current_ns, arg, declared_targets, out);
      }
    }
    _ => {}
  }
}

fn status_rank(status: &str) -> u8 {
  match status {
    "failed" => 3,
    "cascaded" => 2,
    "blocked" => 1,
    _ => 0,
  }
}

fn merge_definition_result(existing: &mut DefinitionResult, incoming: DefinitionResult) {
  let incoming_rank = status_rank(incoming.status);
  let existing_rank = status_rank(existing.status);

  for diagnostic in incoming.diagnostics {
    push_unique_diagnostic(&mut existing.diagnostics, diagnostic);
  }

  if incoming_rank > existing_rank {
    existing.status = incoming.status;
    if incoming.status == "blocked" {
      existing.blocked_by = incoming.blocked_by;
    } else {
      existing.blocked_by.clear();
    }
  } else if incoming_rank == existing_rank && existing.status == "blocked" {
    let mut blockers = existing.blocked_by.iter().cloned().collect::<BTreeSet<_>>();
    blockers.extend(incoming.blocked_by);
    existing.blocked_by = blockers.into_iter().collect();
  }
}

fn push_unique_warning(warnings: &mut Vec<LocatedWarning>, warning: LocatedWarning) {
  let loc = warning.location();
  let duplicate = warnings.iter().any(|existing| {
    let existing_loc = existing.location();
    existing.code() == warning.code()
      && existing.message() == warning.message()
      && existing_loc.ns == loc.ns
      && existing_loc.def == loc.def
      && existing_loc.coord == loc.coord
  });
  if !duplicate {
    warnings.push(warning);
  }
}

/// Build the dependency graph for a specific list of roots, excluding core runtime intrinsics.
pub(crate) fn build_graph_for_roots(
  roots: &[(String, String)],
  include_core: bool,
  intrinsics: Option<&HashSet<String>>,
) -> Result<(DefinitionGraph, Vec<Vec<String>>), String> {
  let mut graph = BTreeMap::new();
  // One analyzer is shared across roots: expanded nodes keep every outgoing edge in
  // `graph`, so later roots only add what is new and the final graph is root-order independent.
  let mut analyzer = CallTreeAnalyzer::new(CallTreeConfig {
    include_core,
    ..CallTreeConfig::default()
  });
  for (ns, definition) in roots {
    let result = analyzer.analyze(ns, definition)?;
    collect_graph(&result.tree, &mut graph);
  }

  if let Some(intrinsics) = intrinsics {
    graph.retain(|definition, _| !intrinsics.contains(definition));
    for dependencies in graph.values_mut() {
      dependencies.retain(|dependency| !intrinsics.contains(dependency));
    }
  }

  let components = strongly_connected_components(&graph);
  Ok((graph, components))
}

/// Collect the definition graph from the entry roots, plus every definition of the
/// project namespaces when the all-definitions scope is requested.
fn reachable_definitions(
  entries: &ProgramEntries,
  all_defs: Option<&AllDefsScope>,
) -> Result<(DefinitionGraph, Vec<Vec<String>>), String> {
  let mut roots = vec![
    (entries.init_ns.to_string(), entries.init_def.to_string()),
    (entries.reload_ns.to_string(), entries.reload_def.to_string()),
  ];
  // When the project itself is calcit.core, its definitions must stay in the graph as edges.
  let mut include_core = false;
  if let Some(scope) = all_defs {
    include_core = scope.roots.iter().any(|(ns, _)| calcit_core::calcit::is_bundled_core_ns(ns));
    roots.extend(scope.roots.iter().cloned());
  }
  build_graph_for_roots(&roots, include_core, all_defs.map(|scope| &scope.intrinsics))
}

fn warning_diagnostic(warning: &LocatedWarning) -> CheckDiagnostic {
  let location = warning.location();
  CheckDiagnostic {
    severity: located_warning_severity(warning),
    code: warning.code().map(str::to_owned),
    message: warning.message().to_owned(),
    definition: format!("{}/{}", location.ns, location.def),
    path: location.coord.to_vec(),
    hint: warning.hint().map(str::to_owned),
    expected: warning.expected().map(str::to_owned),
    actual: warning.actual().map(str::to_owned),
    provenance: Vec::new(),
  }
}

/// Collected preprocessing diagnostics with an `E_` code (or an uncoded
/// `[Error]` message) block the check, so report them as errors; other
/// collected diagnostics keep warning severity.
fn located_warning_severity(warning: &LocatedWarning) -> &'static str {
  if warning
    .code()
    .map_or_else(|| warning.message().starts_with("[Error]"), |code| code.starts_with("E_"))
  {
    "error"
  } else {
    "warning"
  }
}

fn advisory_diagnostic(advisory: &LocatedWarning) -> CheckDiagnostic {
  CheckDiagnostic {
    severity: "note",
    ..warning_diagnostic(advisory)
  }
}

fn error_diagnostic(error: &CalcitErr, fallback: &str) -> CheckDiagnostic {
  let definition = error
    .location
    .as_ref()
    .map(|location| format!("{}/{}", location.ns, location.def))
    .unwrap_or_else(|| fallback.to_owned());
  let path = error.location.as_ref().map(|location| location.coord.to_vec()).unwrap_or_default();
  CheckDiagnostic {
    severity: "error",
    code: error.code.clone(),
    message: error.msg.clone(),
    definition,
    path,
    hint: error.hint.as_deref().map(str::to_owned),
    expected: error.provenance.first().map(|item| item.r#type.clone()),
    actual: error.provenance.first().map(|item| item.output_type.clone()),
    provenance: error.provenance.as_ref().clone(),
  }
}

fn push_unique_diagnostic(diagnostics: &mut Vec<CheckDiagnostic>, diagnostic: CheckDiagnostic) {
  if !diagnostics.iter().any(|item| {
    item.severity == diagnostic.severity
      && item.code == diagnostic.code
      && item.message == diagnostic.message
      && item.definition == diagnostic.definition
      && item.path == diagnostic.path
  }) {
    diagnostics.push(diagnostic);
  }
}

fn take_definition_outcome(
  definition: &str,
  confirmed: &mut BTreeMap<String, Vec<CheckDiagnostic>>,
  cascaded: &mut BTreeMap<String, Vec<CheckDiagnostic>>,
  blockers: &[String],
) -> (&'static str, Vec<String>, Vec<CheckDiagnostic>) {
  if let Some(mut diagnostics) = confirmed.remove(definition) {
    if let Some(extra) = cascaded.remove(definition) {
      for diagnostic in extra {
        push_unique_diagnostic(&mut diagnostics, diagnostic);
      }
    }
    ("failed", Vec::new(), diagnostics)
  } else if let Some(diagnostics) = cascaded.remove(definition) {
    ("cascaded", Vec::new(), diagnostics)
  } else if blockers.is_empty() {
    ("passed", Vec::new(), Vec::new())
  } else {
    ("blocked", blockers.to_vec(), Vec::new())
  }
}

#[derive(Clone, Copy)]
struct JsIsolationContext<'a> {
  non_js_reachable: &'a HashSet<String>,
  base_feature_policy: &'a HashMap<String, FeaturePolicy>,
  declared_targets: Option<&'a HashMap<String, SnapshotTarget>>,
}

fn single_referenced_js_target(
  fqn: &str,
  graph: &DefinitionGraph,
  declared_targets: Option<&HashMap<String, SnapshotTarget>>,
) -> Option<SnapshotTarget> {
  let declared_targets = declared_targets?;
  let mut targets = Vec::new();
  for node in transitive_nodes_from(fqn, graph) {
    if let Some(&target) = declared_targets.get(&node) {
      push_unique_target(&mut targets, target);
    }
    if let Some((node_ns, node_def)) = node.rsplit_once('/') {
      let schema = program::lookup_def_schema(node_ns, node_def);
      collect_schema_declared_targets(node_ns, schema.as_ref(), declared_targets, &mut targets);
    }
  }
  (targets.len() == 1)
    .then(|| targets[0])
    .filter(|target| is_js_target(Some(*target)))
}

fn record_compiled_reachability(ns: &str, def: &str, reachable: &mut HashSet<String>) {
  let mut queue = VecDeque::from([(Arc::<str>::from(ns), Arc::<str>::from(def))]);
  while let Some((cur_ns, cur_def)) = queue.pop_front() {
    let Some(compiled) = program::lookup_compiled_def(&cur_ns, &cur_def) else {
      continue;
    };
    for (dep_ns, dep_def) in program::collect_compiled_dep_names(&compiled.preprocessed_code) {
      if calcit_core::calcit::is_bundled_core_ns(&dep_ns) {
        continue;
      }
      let fqn = format!("{dep_ns}/{dep_def}");
      if reachable.insert(fqn) {
        queue.push_back((dep_ns, dep_def));
      }
    }
  }
}

fn check_definitions_inner(
  graph: &DefinitionGraph,
  components: &[Vec<String>],
  sort_isolated_first: Option<&HashSet<String>>,
  statuses: &mut BTreeMap<String, &'static str>,
  mut discover_reachable: Option<&mut HashSet<String>>,
) -> Vec<DefinitionResult> {
  let mut results = Vec::new();

  for component in components {
    let component_set = component.iter().cloned().collect::<HashSet<_>>();
    let external_blockers = component
      .iter()
      .flat_map(|definition| graph.get(definition).into_iter().flatten())
      .filter(|dependency| !component_set.contains(*dependency))
      .filter(|dependency| matches!(statuses.get(*dependency), Some(&"failed" | &"blocked" | &"cascaded")))
      .cloned()
      .collect::<BTreeSet<_>>()
      .into_iter()
      .collect::<Vec<_>>();
    if !external_blockers.is_empty() {
      for definition in component {
        statuses.insert(definition.clone(), "blocked");
        results.push(DefinitionResult {
          definition: definition.clone(),
          status: "blocked",
          blocked_by: external_blockers.clone(),
          diagnostics: Vec::new(),
        });
      }
      continue;
    }

    let mut confirmed = BTreeMap::<String, Vec<CheckDiagnostic>>::new();
    let mut cascaded = BTreeMap::<String, Vec<CheckDiagnostic>>::new();
    let mut ordered_component: Vec<&String> = component.iter().collect();
    if let Some(non_js_reachable) = sort_isolated_first
      && ordered_component.len() > 1
    {
      ordered_component.sort_by_key(|definition| !is_isolated_js_ffi_definition(definition, non_js_reachable));
    }

    for definition in ordered_component {
      let Some((ns, def)) = definition.split_once('/') else {
        cascaded.entry(definition.clone()).or_default().push(CheckDiagnostic {
          severity: "error",
          code: Some("E_CONFIG_INVALID".to_owned()),
          message: format!("Invalid qualified definition `{definition}`"),
          definition: definition.clone(),
          path: Vec::new(),
          hint: None,
          expected: None,
          actual: None,
          provenance: Vec::new(),
        });
        continue;
      };

      let warnings = RefCell::new(Vec::new());
      let outcome = runner::preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default());
      if let Some(reachable) = discover_reachable.as_deref_mut() {
        record_compiled_reachability(ns, def, reachable);
        if let Err(error) = &outcome
          && let Some(loc) = &error.location
        {
          reachable.insert(format!("{}/{}", loc.ns, loc.def));
        }
      }
      runner::preprocess::drop_macro_owned_proof_warnings(&warnings, 0);
      for diagnostic in warnings.borrow().iter().map(warning_diagnostic) {
        if component_set.contains(&diagnostic.definition) {
          push_unique_diagnostic(confirmed.entry(diagnostic.definition.clone()).or_default(), diagnostic);
        } else {
          push_unique_diagnostic(cascaded.entry(definition.clone()).or_default(), diagnostic);
        }
      }
      if let Err(error) = outcome {
        for diagnostic in error.warnings.iter().map(warning_diagnostic) {
          if component_set.contains(&diagnostic.definition) {
            push_unique_diagnostic(confirmed.entry(diagnostic.definition.clone()).or_default(), diagnostic);
          } else {
            push_unique_diagnostic(cascaded.entry(definition.clone()).or_default(), diagnostic);
          }
        }
        let owner = error.location.as_ref().map(|location| format!("{}/{}", location.ns, location.def));
        let diagnostic = error_diagnostic(&error, definition);
        if let Some(owner) = owner.filter(|owner| component_set.contains(owner)) {
          push_unique_diagnostic(confirmed.entry(owner).or_default(), diagnostic);
        } else {
          push_unique_diagnostic(cascaded.entry(definition.clone()).or_default(), diagnostic);
        }
      }
    }

    let blockers = confirmed
      .keys()
      .chain(cascaded.keys())
      .cloned()
      .collect::<BTreeSet<_>>()
      .into_iter()
      .collect::<Vec<_>>();
    for definition in component {
      let (status, blocked_by, diagnostics) = take_definition_outcome(definition, &mut confirmed, &mut cascaded, &blockers);
      statuses.insert(definition.clone(), status);
      results.push(DefinitionResult {
        definition: definition.clone(),
        status,
        blocked_by,
        diagnostics,
      });
    }
  }
  results
}

fn check_definitions(
  graph: &DefinitionGraph,
  components: &[Vec<String>],
  isolation: Option<JsIsolationContext<'_>>,
) -> (Vec<DefinitionResult>, Option<HashSet<String>>) {
  let Some(iso) = isolation.filter(|_| !runner::preprocess::static_core_mode() && !is_js_target(program::active_entry_target())) else {
    let mut statuses = BTreeMap::new();
    return (check_definitions_inner(graph, components, None, &mut statuses, None), None);
  };

  let mut reachable_components = Vec::new();
  let mut unreachable_components = Vec::new();
  for component in components {
    if component.iter().any(|definition| iso.non_js_reachable.contains(definition)) {
      reachable_components.push(component.clone());
    } else {
      unreachable_components.push(component.clone());
    }
  }

  let mut statuses = BTreeMap::new();
  let mut expanded_reachable = iso.non_js_reachable.clone();
  let reachable_results = check_definitions_inner(graph, &reachable_components, None, &mut statuses, Some(&mut expanded_reachable));
  let mut fallback_js_targets = HashMap::new();
  for definition in unreachable_components.iter().flatten() {
    if is_isolated_js_ffi_definition(definition, &expanded_reachable)
      && !iso.declared_targets.is_some_and(|dt| dt.contains_key(definition))
      && let Some(target) = single_referenced_js_target(definition, graph, iso.declared_targets)
    {
      fallback_js_targets.insert(definition.clone(), target);
    }
  }
  let scope_config = runner::preprocess::IsolatedJsFfiScopeConfig {
    base_target: program::active_entry_target(),
    base_feature_policy: iso.base_feature_policy.clone(),
    non_js_reachable: expanded_reachable.clone(),
    fallback_js_targets,
  };
  let unreachable_results = runner::preprocess::with_isolated_js_ffi_scope(Some(scope_config), || {
    check_definitions_inner(graph, &unreachable_components, Some(&expanded_reachable), &mut statuses, None)
  });

  let mut by_definition = reachable_results
    .into_iter()
    .chain(unreachable_results)
    .map(|result| (result.definition.clone(), result))
    .collect::<HashMap<_, _>>();
  let mut ordered = Vec::with_capacity(by_definition.len());
  for component in components {
    for definition in component {
      if let Some(result) = by_definition.remove(definition) {
        ordered.push(result);
      }
    }
  }
  (ordered, Some(expanded_reachable))
}

/// Marks passed definitions blocked when a definition they depend on failed
/// after the ordinary check, such as for a bare broad type (#2504).
/// `components` are in dependency order, so blocks propagate in one pass.
fn block_dependents_of_failed(graph: &DefinitionGraph, components: &[Vec<String>], results: &mut [DefinitionResult]) {
  let mut statuses = results
    .iter()
    .map(|result| (result.definition.clone(), result.status))
    .collect::<HashMap<_, _>>();
  for component in components {
    let component_set = component.iter().collect::<HashSet<_>>();
    let blockers = component
      .iter()
      .flat_map(|definition| graph.get(definition).into_iter().flatten())
      .filter(|dependency| !component_set.contains(dependency))
      .chain(component.iter())
      .filter(|dependency| matches!(statuses.get(*dependency), Some(&"failed" | &"blocked" | &"cascaded")))
      .cloned()
      .collect::<BTreeSet<_>>();
    if blockers.is_empty() {
      continue;
    }
    for definition in component {
      let Some(result) = results
        .iter_mut()
        .find(|result| &result.definition == definition && result.status == "passed")
      else {
        continue;
      };
      result.status = "blocked";
      result.blocked_by = blockers.iter().filter(|blocker| *blocker != definition).cloned().collect();
      statuses.insert(definition.clone(), "blocked");
    }
  }
}

fn print_root_cause_groups(groups: &[RootCauseGroup]) {
  if groups.is_empty() {
    return;
  }
  println!("\n## Root cause groups\n");
  for group in groups {
    let code = group.code.as_deref().unwrap_or("unclassified");
    let message = condense_compact_text(&group.message);
    let locations = group
      .locations
      .iter()
      .map(|loc| {
        if loc.path.is_empty() {
          format!("`{}`", loc.definition)
        } else {
          format!("`{}`@{}", loc.definition, format_path(&loc.path))
        }
      })
      .collect::<Vec<_>>()
      .join(", ");
    let mut line = if message.is_empty() {
      format!("- `{code}` ({}x) — {locations}", group.count)
    } else {
      format!("- `{code}` ({}x): {message} — {locations}", group.count)
    };
    if let Some(hint) = group.hint.as_deref().map(condense_compact_text).filter(|text| !text.is_empty()) {
      line.push_str(&format!(" (hint: {hint})"));
    }
    println!("{line}");
  }
}

fn render_diagnostic_snippet(definition: &str, path: &[u16]) -> Option<String> {
  if path.is_empty() {
    return None;
  }
  let (ns, def) = definition.split_once('/')?;
  let code = program::lookup_def_cirru(ns, def)?;
  calcit_core::data::cirru_snippet::render_cirru_coord_snippet(&code, path)
}

fn print_human(data: &CheckData) {
  println!("# Strict check\n");
  println!("- status: **{}**", data.status.to_uppercase());
  println!("- scope: {}", data.scope);
  if data.root_cause_only {
    println!(
      "- root-cause-only: true (suppressed {} downstream blocked/cascaded definition(s); rerun without --root-cause-only to see them)",
      data.suppressed_downstream.unwrap_or(0)
    );
  }
  println!(
    "- entries: {}",
    data.entries.iter().map(|entry| format!("`{entry}`")).collect::<Vec<_>>().join(", ")
  );
  println!("- definitions: {}", data.summary.total);
  println!("- failed: {}", data.summary.failed);
  println!("- blocked: {}", data.summary.blocked);
  println!("- cascaded: {}", data.summary.cascaded);
  if data.root_cause_only {
    print_root_cause_groups(&data.root_cause_groups);
  }
  for result in &data.definitions {
    println!("\n## `{}`\n", result.definition);
    println!("- status: **{}**", result.status.to_uppercase());
    if !result.blocked_by.is_empty() {
      println!(
        "- blocked by: {}",
        result
          .blocked_by
          .iter()
          .map(|item| format!("`{item}`"))
          .collect::<Vec<_>>()
          .join(", ")
      );
    }
    for diagnostic in &result.diagnostics {
      let code = diagnostic.code.as_deref().unwrap_or("unclassified");
      println!("- {} `{code}`", diagnostic.severity);
      println!("\n```text\n{}\n```", diagnostic.message);
      if let Some(snippet) = render_diagnostic_snippet(&diagnostic.definition, &diagnostic.path) {
        println!("\n```cirru\n{snippet}\n```");
      }
      if let Some(expected) = &diagnostic.expected {
        println!("\n- expected: `{expected}`");
      }
      if let Some(actual) = &diagnostic.actual {
        println!("- actual: `{actual}`");
      }
      if let Some(hint) = &diagnostic.hint {
        println!("\n> {hint}");
      }
    }
  }
  if data.root_cause_only && (data.suppressed_downstream.unwrap_or(0) > 0 || !data.definitions.is_empty()) {
    println!("\n- next: rerun without `--root-cause-only` to see full dependency chains and downstream diagnostics.");
  }
}

fn compact_hint(hint: Option<&str>) -> Option<String> {
  hint.map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

fn normalize_group_message(message: &str, definition: &str) -> String {
  if definition.is_empty() {
    message.to_owned()
  } else {
    message.replace(definition, "<definition>")
  }
}

fn build_root_cause_groups(definitions: &[DefinitionResult]) -> Vec<RootCauseGroup> {
  type GroupKey = (Option<String>, String, Option<String>);
  let mut grouped: BTreeMap<GroupKey, (String, Vec<RootCauseLocation>)> = BTreeMap::new();
  for result in definitions {
    for diag in &result.diagnostics {
      let normalized = normalize_group_message(&diag.message, &diag.definition);
      let key = (diag.code.clone(), normalized, compact_hint(diag.hint.as_deref()));
      let location = RootCauseLocation {
        definition: diag.definition.clone(),
        path: diag.path.clone(),
      };
      let (_, locations) = grouped.entry(key).or_insert_with(|| (diag.message.clone(), Vec::new()));
      if !locations.contains(&location) {
        locations.push(location);
      }
    }
  }
  let mut groups: Vec<RootCauseGroup> = grouped
    .into_iter()
    .map(|((code, normalized_message, hint), (first_message, locations))| {
      let count = locations.len();
      let message = if count > 1 { normalized_message } else { first_message };
      RootCauseGroup {
        code,
        message,
        hint,
        count,
        locations,
      }
    })
    .collect();
  groups.sort_by(|a, b| {
    b.count
      .cmp(&a.count)
      .then_with(|| a.code.cmp(&b.code))
      .then_with(|| a.message.cmp(&b.message))
  });
  groups
}

fn apply_root_cause_filter(mut data: CheckData) -> CheckData {
  let has_failed = data.summary.failed > 0;
  let suppressed = if has_failed {
    data.summary.blocked + data.summary.cascaded
  } else {
    data.summary.blocked
  };
  data.definitions.retain(|result| {
    if has_failed {
      result.status == "failed"
    } else {
      result.status == "cascaded"
    }
  });
  data.root_cause_groups = build_root_cause_groups(&data.definitions);
  data.root_cause_only = true;
  data.suppressed_downstream = Some(suppressed);
  data
}

fn compact_check_data(data: &CheckData, failures_only: bool) -> CompactCheckData {
  let definitions = data
    .definitions
    .iter()
    .filter(|result| result.status != "passed" && (!failures_only || result.status != "blocked"))
    .map(|result| CompactDefinitionResult {
      definition: result.definition.clone(),
      status: result.status,
      blocked_by: result.blocked_by.clone(),
      diagnostics: result
        .diagnostics
        .iter()
        .map(|diag| CompactCheckDiagnostic {
          severity: diag.severity,
          code: diag.code.clone(),
          message: diag.message.clone(),
          definition: (diag.definition != result.definition).then(|| diag.definition.clone()),
          path: diag.path.clone(),
          hint: compact_hint(diag.hint.as_deref()),
        })
        .collect(),
    })
    .collect();

  let advisories = data
    .advisories
    .iter()
    .map(|advisory| CompactCheckDiagnostic {
      severity: advisory.severity,
      code: advisory.code.clone(),
      message: advisory.message.clone(),
      definition: Some(advisory.definition.clone()),
      path: advisory.path.clone(),
      hint: compact_hint(advisory.hint.as_deref()),
    })
    .collect();

  CompactCheckData {
    status: data.status,
    scope: data.scope,
    summary_only: true,
    failures_only,
    root_cause_only: data.root_cause_only,
    suppressed_downstream: data.suppressed_downstream,
    entries: data.entries.clone(),
    summary: data.summary.clone(),
    root_cause_groups: data.root_cause_groups.clone(),
    definitions,
    advisories,
  }
}

fn format_path(path: &[u16]) -> String {
  path.iter().map(u16::to_string).collect::<Vec<_>>().join(".")
}

fn condense_compact_text(text: &str) -> String {
  text
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join(" | ")
}

fn format_compact_diagnostic(diag: &CompactCheckDiagnostic) -> String {
  let code = diag.code.as_deref().unwrap_or("unclassified");
  let owner = diag.definition.as_ref().map(|name| format!(" in `{name}`")).unwrap_or_default();
  let coord = if diag.path.is_empty() {
    String::new()
  } else {
    format!(" @{}", format_path(&diag.path))
  };
  let message = condense_compact_text(&diag.message);
  let mut line = if message.is_empty() {
    format!("{} `{code}`{owner}{coord}", diag.severity)
  } else {
    format!("{} `{code}`{owner}{coord}: {message}", diag.severity)
  };
  if let Some(hint) = diag.hint.as_deref().map(condense_compact_text).filter(|text| !text.is_empty()) {
    line.push_str(&format!(" (hint: {hint})"));
  }
  line
}

fn print_human_compact(data: &CompactCheckData) {
  println!("# Strict check\n");
  println!("- status: **{}**", data.status.to_uppercase());
  println!("- scope: {}", data.scope);
  println!("- summary-only: true");
  if data.failures_only {
    println!("- failures-only: true (blocked details omitted; rerun without --failures-only to see them)");
  }
  if data.root_cause_only {
    println!(
      "- root-cause-only: true (suppressed {} downstream blocked/cascaded definition(s); rerun without --root-cause-only to see them)",
      data.suppressed_downstream.unwrap_or(0)
    );
  }
  println!(
    "- entries: {}",
    data.entries.iter().map(|entry| format!("`{entry}`")).collect::<Vec<_>>().join(", ")
  );
  println!("- definitions: {}", data.summary.total);
  println!("- passed: {}", data.summary.passed);
  println!("- failed: {}", data.summary.failed);
  println!("- blocked: {}", data.summary.blocked);
  println!("- cascaded: {}", data.summary.cascaded);
  if data.root_cause_only {
    print_root_cause_groups(&data.root_cause_groups);
  }

  let failing: Vec<_> = data
    .definitions
    .iter()
    .filter(|result| result.status == "failed" || result.status == "cascaded")
    .collect();
  if !failing.is_empty() {
    println!("\n## Failed\n");
    for result in failing {
      if result.diagnostics.is_empty() {
        println!("- `{}` (**{}**)", result.definition, result.status.to_uppercase());
      } else if result.diagnostics.len() == 1 {
        println!(
          "- `{}` (**{}**): {}",
          result.definition,
          result.status.to_uppercase(),
          format_compact_diagnostic(&result.diagnostics[0])
        );
      } else {
        println!("- `{}` (**{}**)", result.definition, result.status.to_uppercase());
        for diagnostic in &result.diagnostics {
          println!("  - {}", format_compact_diagnostic(diagnostic));
        }
      }
    }
  }

  let blocked: Vec<_> = data.definitions.iter().filter(|result| result.status == "blocked").collect();
  if !blocked.is_empty() {
    println!("\n## Blocked\n");
    for result in blocked {
      let blockers = result
        .blocked_by
        .iter()
        .map(|item| format!("`{item}`"))
        .collect::<Vec<_>>()
        .join(", ");
      println!("- `{}` — blocked by {blockers}", result.definition);
    }
  }

  if !data.definitions.is_empty() {
    if data.root_cause_only && data.failures_only {
      println!(
        "\n- next: rerun without `--summary-only`, `--failures-only`, and `--root-cause-only` (or run `--check-only --ns <ns>`) for full provenance, dependency chains, and type details."
      );
    } else if data.root_cause_only {
      println!(
        "\n- next: rerun without `--summary-only` and `--root-cause-only` (or run `--check-only --ns <ns>`) for full provenance, dependency chains, and type details."
      );
    } else if data.failures_only {
      println!(
        "\n- next: rerun without `--summary-only` and `--failures-only` (or run `--check-only --ns <ns>`) for full provenance and type details."
      );
    } else {
      println!("\n- next: rerun without `--summary-only` (or run `--check-only --ns <ns>`) for full provenance and type details.");
    }
  }
}

fn apply_broad_type_errors(
  graph: &DefinitionGraph,
  definitions: &[Vec<String>],
  results: &mut Vec<DefinitionResult>,
  broad_type_errors: &[LocatedWarning],
) {
  // Bare broad types (#2504) and Options erased to nil (#2124) are errors
  // since 0.36.0: they fail the definition that writes them, reachable or not.
  for error in broad_type_errors {
    let diagnostic = CheckDiagnostic {
      severity: "error",
      ..warning_diagnostic(error)
    };
    match results.iter_mut().find(|result| result.definition == diagnostic.definition) {
      Some(result) => {
        result.status = "failed";
        result.blocked_by.clear();
        push_unique_diagnostic(&mut result.diagnostics, diagnostic);
      }
      None => results.push(DefinitionResult {
        definition: diagnostic.definition.clone(),
        status: "failed",
        blocked_by: vec![],
        diagnostics: vec![diagnostic],
      }),
    }
  }
  if !broad_type_errors.is_empty() {
    block_dependents_of_failed(graph, definitions, results);
  }
}

/// Run the ordinary check + default proof audit on a single dependency graph
/// under the currently active entry context.
fn run_graph_pass(
  graph: &DefinitionGraph,
  definitions: &[Vec<String>],
  isolation: Option<JsIsolationContext<'_>>,
) -> (Vec<DefinitionResult>, Vec<LocatedWarning>, Vec<LocatedWarning>) {
  let (mut results, expanded_reachable) = check_definitions(graph, definitions, isolation);
  let (broad_type_errors, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  // The proof audit re-checks the components that passed the ordinary check,
  // so ordinary rejections keep their own diagnostics (#2121). It runs even
  // when another definition failed, so an unrelated warning cannot leave an
  // unproven definition counted as passed (#2591). One audit covers the
  // whole check, so shared dependencies are proved once.
  if runner::preprocess::default_proof_enabled() {
    let passed = results
      .iter()
      .filter(|result| result.status == "passed")
      .map(|result| result.definition.clone())
      .collect::<HashSet<_>>();
    // A passed definition never depends on a failed one (it would be blocked),
    // so these components are closed under their dependencies.
    let passed_components = definitions
      .iter()
      .filter(|component| component.iter().all(|definition| passed.contains(definition)))
      .cloned()
      .collect::<Vec<_>>();
    if !passed_components.is_empty() {
      let audit_isolation = isolation.map(|iso| JsIsolationContext {
        non_js_reachable: expanded_reachable.as_ref().unwrap_or(iso.non_js_reachable),
        base_feature_policy: iso.base_feature_policy,
        declared_targets: iso.declared_targets,
      });
      let mut audited = runner::preprocess::with_default_proof(|| check_definitions(graph, &passed_components, audit_isolation).0)
        .into_iter()
        .map(|result| (result.definition.clone(), result))
        .collect::<HashMap<_, _>>();
      for result in &mut results {
        if let Some(audited) = audited.remove(&result.definition) {
          *result = audited;
        }
      }
      // The audit re-preprocesses the same code; its advisories repeat the ordinary ones.
      drop(runner::preprocess::take_advisories());
    }
  }
  (results, broad_type_errors, advisories)
}

fn find_entry_with_target(entry_contexts: &[EntryCheckContext], target: SnapshotTarget) -> Option<usize> {
  entry_contexts.iter().position(|ctx| ctx.target == Some(target))
}

fn transitive_nodes_from(start: &str, graph: &DefinitionGraph) -> BTreeSet<String> {
  let mut visited = BTreeSet::new();
  let mut queue = VecDeque::new();
  visited.insert(start.to_owned());
  queue.push_back(start.to_owned());
  while let Some(node) = queue.pop_front() {
    if let Some(deps) = graph.get(&node) {
      for dep in deps {
        if visited.insert(dep.clone()) {
          queue.push_back(dep.clone());
        }
      }
    }
  }
  visited
}

fn assign_unwired_entry_owner(
  ns: &str,
  def: &str,
  scope: &AllDefsScope,
  ns_entry_targets: &HashMap<String, Vec<SnapshotTarget>>,
  ns_entry_indices: &HashMap<String, BTreeSet<usize>>,
  unwired_graph: &DefinitionGraph,
) -> usize {
  let fqn = format!("{ns}/{def}");

  let declares_js_ffi =
    !runner::preprocess::static_core_mode() && schema_declares_js_ffi_feature(program::lookup_def_schema(ns, def).as_ref());
  let own_declared_target = scope.declared_targets.get(&fqn).copied();

  let mut referenced_targets = Vec::new();
  for node in transitive_nodes_from(&fqn, unwired_graph) {
    if let Some(&target) = scope.declared_targets.get(&node) {
      push_unique_target(&mut referenced_targets, target);
    }
    if let Some((node_ns, node_def)) = node.rsplit_once('/') {
      let schema = program::lookup_def_schema(node_ns, node_def);
      collect_schema_declared_targets(node_ns, schema.as_ref(), &scope.declared_targets, &mut referenced_targets);
    }
  }

  // 1. Own declared `:ffi :target` on the definition itself.
  if let Some(target) = own_declared_target {
    if let Some(idx) = find_entry_with_target(&scope.entry_contexts, target) {
      return idx;
    }
    // When an isolated `:js-ffi` adapter declares a specific JS target (e.g. `:node`)
    // that has no matching entry, route it to a non-JS entry (if any) so `JsFfiCapabilityScope`
    // checks it under its declared target rather than a conflicting JS entry (#3260).
    if declares_js_ffi
      && is_js_target(Some(target))
      && let Some(idx) = scope.entry_contexts.iter().position(|ctx| is_non_js_entry(ctx.target, ctx.mode))
    {
      return idx;
    }
  }

  // 2. Exclusive namespace owner: all reached definitions in `ns` share one target.
  // An unwired `:features :js-ffi` adapter in a cross-target namespace is not owned by a
  // non-JS target, nor by a conflicting JS target when an unambiguous target has no entry (#3260).
  let unambiguous_unmatched_js_ref = declares_js_ffi
    && referenced_targets.len() == 1
    && is_js_target(Some(referenced_targets[0]))
    && find_entry_with_target(&scope.entry_contexts, referenced_targets[0]).is_none();
  if let Some(targets) = ns_entry_targets.get(ns)
    && targets.len() == 1
    && let Some(&target) = targets.first()
    && (!declares_js_ffi || is_js_target(Some(target)))
    && own_declared_target.is_none_or(|decl| decl == target)
    && !(unambiguous_unmatched_js_ref && referenced_targets[0] != target)
  {
    if let Some(indices) = ns_entry_indices.get(ns)
      && let Some(&idx) = indices.iter().find(|&&idx| scope.entry_contexts[idx].target == Some(target))
    {
      return idx;
    }
    if let Some(idx) = find_entry_with_target(&scope.entry_contexts, target) {
      return idx;
    }
  }

  // 3. Unambiguous `:ffi :target` referenced by the definition's transitive call
  // graph or schemas. Conflicting targets (len > 1) fall back to the selected entry
  // so `E_TARGET_MISMATCH` is still reported.
  if referenced_targets.len() == 1
    && let Some(&target) = referenced_targets.first()
  {
    if let Some(idx) = find_entry_with_target(&scope.entry_contexts, target) {
      return idx;
    }
    if declares_js_ffi
      && is_js_target(Some(target))
      && let Some(idx) = scope.entry_contexts.iter().position(|ctx| is_non_js_entry(ctx.target, ctx.mode))
    {
      return idx;
    }
  }

  // 4. Unwired `:features :js-ffi` adapter without a target constraint prefers a JS entry (#3260).
  if declares_js_ffi
    && own_declared_target.is_none()
    && referenced_targets.is_empty()
    && let Some(idx) = scope.entry_contexts.iter().position(|ctx| is_js_target(ctx.target))
  {
    return idx;
  }

  // 5. Default fallback: selected entry.
  0
}

struct MultiEntryCheckOutcome {
  entries: Vec<String>,
  results: Vec<DefinitionResult>,
  advisories: Vec<LocatedWarning>,
}

fn run_multi_entry_all_defs(scope: &AllDefsScope) -> Result<MultiEntryCheckOutcome, String> {
  let include_core = scope.roots.iter().any(|(ns, _)| calcit_core::calcit::is_bundled_core_ns(ns));
  let entry_count = scope.entry_contexts.len();

  // Collect each entry's reachable closure so every definition reached by an
  // entry is checked under that entry's own target, type slots, and policy.
  let mut entry_roots: Vec<Vec<(String, String)>> = vec![Vec::new(); entry_count];
  let mut reached_definitions = HashSet::<String>::new();
  let mut ns_entry_targets = HashMap::<String, Vec<SnapshotTarget>>::new();
  let mut ns_entry_indices = HashMap::<String, BTreeSet<usize>>::new();

  for (idx, ctx) in scope.entry_contexts.iter().enumerate() {
    let mut roots = Vec::new();
    for (ns, def) in [(&ctx.init_ns, &ctx.init_def), (&ctx.reload_ns, &ctx.reload_def)] {
      let pair = (ns.clone(), def.clone());
      if !roots.contains(&pair) {
        roots.push(pair);
      }
    }
    if roots.is_empty() {
      continue;
    }
    let (graph, _) = build_graph_for_roots(&roots, include_core, Some(&scope.intrinsics))?;
    for fqn in graph.keys() {
      reached_definitions.insert(fqn.clone());
      if let Some((ns, _)) = fqn.rsplit_once('/')
        && scope.project_namespaces.contains(ns)
      {
        ns_entry_indices.entry(ns.to_owned()).or_default().insert(idx);
        if let Some(target) = ctx.target {
          push_unique_target(ns_entry_targets.entry(ns.to_owned()).or_default(), target);
        }
      }
    }
    if is_non_js_entry(ctx.target, ctx.mode)
      && let Some(entry_set) = scope.non_js_reachability.as_ref().and_then(|r| r.by_entry.get(&ctx.name))
    {
      let mut extra_fqns = entry_set.iter().collect::<Vec<_>>();
      extra_fqns.sort();
      for fqn in extra_fqns {
        reached_definitions.insert(fqn.clone());
        if let Some((ns, _)) = fqn.rsplit_once('/')
          && scope.project_namespaces.contains(ns)
        {
          ns_entry_indices.entry(ns.to_owned()).or_default().insert(idx);
          if let Some(target) = ctx.target {
            push_unique_target(ns_entry_targets.entry(ns.to_owned()).or_default(), target);
          }
        }
        if !graph.contains_key(fqn)
          && let Some((ns, def)) = fqn.split_once('/')
        {
          let pair = (ns.to_owned(), def.to_owned());
          if !roots.contains(&pair) {
            roots.push(pair);
          }
        }
      }
    }
    entry_roots[idx] = roots;
  }

  // Assign unwired project definitions to their true entry context using a
  // single full graph so transitive target discovery is order-independent.
  let unwired_roots = scope
    .roots
    .iter()
    .filter(|(ns, def)| !reached_definitions.contains(&format!("{ns}/{def}")))
    .cloned()
    .collect::<Vec<_>>();
  if !unwired_roots.is_empty() {
    let (unwired_graph, _) = build_graph_for_roots(&unwired_roots, include_core, Some(&scope.intrinsics))?;
    for (ns, def) in &unwired_roots {
      let owner = assign_unwired_entry_owner(ns, def, scope, &ns_entry_targets, &ns_entry_indices, &unwired_graph);
      let pair = (ns.clone(), def.clone());
      if !entry_roots[owner].contains(&pair) {
        entry_roots[owner].push(pair);
      }
    }
  }

  // Drain snapshot-level advisories (e.g. bare broad types) before per-entry passes.
  let (snapshot_broad_errors, initial_advisories) =
    runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  let mut all_advisories = Vec::new();
  for advisory in initial_advisories {
    push_unique_warning(&mut all_advisories, advisory);
  }

  let _context_guard = EntryContextGuard::capture(&scope.entry_contexts[0].feature_policy);
  let mut merged_results = BTreeMap::<String, DefinitionResult>::new();
  let mut union_graph = DefinitionGraph::new();
  let mut checked_entries = Vec::<String>::new();

  for (idx, ctx) in scope.entry_contexts.iter().enumerate() {
    if entry_roots[idx].is_empty() {
      continue;
    }
    for entry_fn in [&ctx.init_fn, &ctx.reload_fn] {
      if !checked_entries.contains(entry_fn) {
        checked_entries.push(entry_fn.clone());
      }
    }
    let (entry_graph, entry_components) = build_graph_for_roots(&entry_roots[idx], include_core, Some(&scope.intrinsics))?;
    for (node, deps) in &entry_graph {
      union_graph.entry(node.clone()).or_default().extend(deps.iter().cloned());
    }

    program::configure_entry_target(ctx.target);
    program::configure_entry_feature_policy(&ctx.feature_policy);
    calcit_core::calcit::configure_entry_type_slots(&ctx.type_slots)
      .map_err(|message| format!("entries.{}.type-slots: {message}", ctx.name))?;

    let isolation = scope.non_js_reachability.as_ref().map(|reachability| JsIsolationContext {
      non_js_reachable: &reachability.all_non_js,
      base_feature_policy: &ctx.feature_policy,
      declared_targets: Some(&scope.declared_targets),
    });
    let (mut entry_results, entry_broad_errors, entry_advisories) =
      runner::preprocess::with_restored_compiled_program(|| run_graph_pass(&entry_graph, &entry_components, isolation));
    apply_broad_type_errors(&entry_graph, &entry_components, &mut entry_results, &entry_broad_errors);
    for advisory in entry_advisories {
      push_unique_warning(&mut all_advisories, advisory);
    }
    for result in entry_results {
      match merged_results.get_mut(&result.definition) {
        Some(existing) => merge_definition_result(existing, result),
        None => {
          merged_results.insert(result.definition.clone(), result);
        }
      }
    }
  }

  let union_components = strongly_connected_components(&union_graph);
  let mut results = Vec::with_capacity(merged_results.len());
  for component in &union_components {
    for definition in component {
      if let Some(result) = merged_results.remove(definition) {
        results.push(result);
      }
    }
  }
  results.extend(merged_results.into_values());

  apply_broad_type_errors(&union_graph, &union_components, &mut results, &snapshot_broad_errors);

  Ok(MultiEntryCheckOutcome {
    entries: checked_entries,
    results,
    advisories: all_advisories,
  })
}

/// Preprocess all definitions in `target_namespaces` for `calcit analyze typed-ir`,
/// invoking `on_entry` once per entry context while that entry's target, feature policy,
/// and type-slots are active. Shared definitions reached by multiple entries are checked
/// under every entry that reaches them.
pub(crate) fn for_each_typed_ir_entry_context<F>(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  target_namespaces: &BTreeSet<String>,
  mut on_entry: F,
) -> Result<(), String>
where
  F: FnMut(&BTreeSet<(String, String)>) -> Result<(), String>,
{
  let active = snapshot.active_entry()?;
  let (init_ns, init_def) = calcit_core::util::string::extract_ns_def(&active.init_fn)?;
  let (reload_ns, reload_def) = calcit_core::util::string::extract_ns_def(&active.reload_fn)?;
  let selected_entries = ProgramEntries {
    init_fn: Arc::from(active.init_fn.as_str()),
    init_ns: Arc::from(init_ns.as_str()),
    init_def: Arc::from(init_def.as_str()),
    reload_fn: Arc::from(active.reload_fn.as_str()),
    reload_ns: Arc::from(reload_ns.as_str()),
    reload_def: Arc::from(reload_def.as_str()),
  };
  let scope = AllDefsScope::from_snapshot(snapshot, project_namespaces, &selected_entries)?;

  let mut target_defs = Vec::new();
  for ns in target_namespaces {
    if let Some(file) = snapshot.files.get(ns) {
      let mut def_names: Vec<&String> = file.defs.keys().collect();
      def_names.sort();
      for def_name in def_names {
        let fqn = format!("{ns}/{def_name}");
        if !scope.intrinsics.contains(&fqn) {
          target_defs.push((ns.clone(), def_name.clone()));
        }
      }
    }
  }
  if target_defs.is_empty() {
    return Ok(());
  }

  let fallback_js_targets = match &scope.non_js_reachability {
    Some(reachability) => collect_isolated_fallback_js_targets(snapshot, &reachability.all_non_js)?,
    None => HashMap::new(),
  };

  let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(Vec::new());
  let call_stack = CallStackList::default();

  if scope.has_multiple_targets() || scope.entry_contexts.len() > 1 {
    let include_core = scope.roots.iter().any(|(ns, _)| calcit_core::calcit::is_bundled_core_ns(ns));
    let entry_count = scope.entry_contexts.len();
    let mut reached_definitions = HashSet::<String>::new();
    let mut entry_reached: Vec<HashSet<String>> = vec![HashSet::new(); entry_count];
    let mut ns_entry_targets = HashMap::<String, Vec<SnapshotTarget>>::new();
    let mut ns_entry_indices = HashMap::<String, BTreeSet<usize>>::new();

    for (idx, ctx) in scope.entry_contexts.iter().enumerate() {
      let mut roots = Vec::new();
      for (ns, def) in [(&ctx.init_ns, &ctx.init_def), (&ctx.reload_ns, &ctx.reload_def)] {
        let pair = (ns.clone(), def.clone());
        if !roots.contains(&pair) {
          roots.push(pair);
        }
      }
      if roots.is_empty() {
        continue;
      }
      let (graph, _) = build_graph_for_roots(&roots, include_core, Some(&scope.intrinsics))?;
      for fqn in graph.keys() {
        reached_definitions.insert(fqn.clone());
        entry_reached[idx].insert(fqn.clone());
        if let Some((ns, _)) = fqn.rsplit_once('/')
          && scope.project_namespaces.contains(ns)
        {
          ns_entry_indices.entry(ns.to_owned()).or_default().insert(idx);
          if let Some(target) = ctx.target {
            push_unique_target(ns_entry_targets.entry(ns.to_owned()).or_default(), target);
          }
        }
      }
      if is_non_js_entry(ctx.target, ctx.mode)
        && let Some(entry_set) = scope.non_js_reachability.as_ref().and_then(|r| r.by_entry.get(&ctx.name))
      {
        let mut extra_fqns = entry_set.iter().collect::<Vec<_>>();
        extra_fqns.sort();
        for fqn in extra_fqns {
          reached_definitions.insert(fqn.clone());
          entry_reached[idx].insert(fqn.clone());
          if let Some((ns, _)) = fqn.rsplit_once('/')
            && scope.project_namespaces.contains(ns)
          {
            ns_entry_indices.entry(ns.to_owned()).or_default().insert(idx);
            if let Some(target) = ctx.target {
              push_unique_target(ns_entry_targets.entry(ns.to_owned()).or_default(), target);
            }
          }
        }
      }
    }

    let unwired_roots = scope
      .roots
      .iter()
      .filter(|(ns, def)| !reached_definitions.contains(&format!("{ns}/{def}")))
      .cloned()
      .collect::<Vec<_>>();
    let unwired_graph = if unwired_roots.is_empty() {
      DefinitionGraph::new()
    } else {
      build_graph_for_roots(&unwired_roots, include_core, Some(&scope.intrinsics))?.0
    };

    let mut owned_defs: Vec<BTreeSet<(String, String)>> = vec![BTreeSet::new(); entry_count];
    for (ns, def) in target_defs {
      let fqn = format!("{ns}/{def}");
      let mut matched_any = false;
      for (idx, reached) in entry_reached.iter().enumerate() {
        if reached.contains(&fqn) {
          owned_defs[idx].insert((ns.clone(), def.clone()));
          matched_any = true;
        }
      }
      if !matched_any {
        let owner = assign_unwired_entry_owner(&ns, &def, &scope, &ns_entry_targets, &ns_entry_indices, &unwired_graph);
        owned_defs[owner].insert((ns, def));
      }
    }

    let _context_guard = EntryContextGuard::capture(&scope.entry_contexts[0].feature_policy);
    for (idx, ctx) in scope.entry_contexts.iter().enumerate() {
      if owned_defs[idx].is_empty() {
        continue;
      }
      program::configure_entry_target(ctx.target);
      program::configure_entry_feature_policy(&ctx.feature_policy);
      calcit_core::calcit::configure_entry_type_slots(&ctx.type_slots)
        .map_err(|message| format!("entries.{}.type-slots: {message}", ctx.name))?;

      let isolated_scope = if !runner::preprocess::static_core_mode()
        && !is_js_target(ctx.target)
        && let Some(reachability) = &scope.non_js_reachability
      {
        Some(runner::preprocess::IsolatedJsFfiScopeConfig {
          base_target: ctx.target,
          base_feature_policy: ctx.feature_policy.clone(),
          non_js_reachable: reachability.all_non_js.clone(),
          fallback_js_targets: fallback_js_targets.clone(),
        })
      } else {
        None
      };

      let entry_defs = &owned_defs[idx];
      runner::preprocess::with_restored_compiled_program(|| -> Result<(), String> {
        runner::preprocess::with_isolated_js_ffi_scope(isolated_scope, || -> Result<(), String> {
          for (ns, def_name) in entry_defs {
            runner::preprocess::ensure_ns_def_compiled(ns, def_name, &warnings, &call_stack)
              .map_err(|failure| format!("Failed to preprocess `{ns}/{def_name}`: {}", failure.msg))?;
          }
          Ok(())
        })?;
        on_entry(entry_defs)
      })?;
    }
    Ok(())
  } else {
    let base_target = program::active_entry_target();
    let base_policy = scope
      .entry_contexts
      .first()
      .map(|ctx| ctx.feature_policy.clone())
      .unwrap_or_default();
    let isolated_scope = if !runner::preprocess::static_core_mode()
      && !is_js_target(base_target)
      && let Some(reachability) = &scope.non_js_reachability
    {
      Some(runner::preprocess::IsolatedJsFfiScopeConfig {
        base_target,
        base_feature_policy: base_policy,
        non_js_reachable: reachability.all_non_js.clone(),
        fallback_js_targets,
      })
    } else {
      None
    };

    let all_defs: BTreeSet<(String, String)> = target_defs.into_iter().collect();
    runner::preprocess::with_isolated_js_ffi_scope(isolated_scope, || -> Result<(), String> {
      for (ns, def_name) in &all_defs {
        runner::preprocess::ensure_ns_def_compiled(ns, def_name, &warnings, &call_stack)
          .map_err(|failure| format!("Failed to preprocess `{ns}/{def_name}`: {}", failure.msg))?;
      }
      Ok(())
    })?;
    on_entry(&all_defs)
  }
}

pub fn run(
  entries: &ProgramEntries,
  raw_format: &str,
  all_defs: Option<&AllDefsScope>,
  summary_only: bool,
  failures_only: bool,
  root_cause_only: bool,
) -> Result<(), String> {
  let format = StructuredOutputFormat::parse(raw_format, "check-only")?;
  let _output_guard = crate::ProgramOutputGuard::new(format != StructuredOutputFormat::Human, false);
  let (checked_entries, results, advisories) = match all_defs {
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
    suppressed_downstream: None,
    entries: checked_entries,
    summary,
    root_cause_groups: Vec::new(),
    definitions: results,
    advisories: advisories.iter().map(advisory_diagnostic).collect(),
  };
  let data = if root_cause_only { apply_root_cause_filter(data) } else { data };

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

#[cfg(test)]
mod tests {
  use super::{
    CheckData, CheckDiagnostic, CheckSummary, DefinitionResult, compact_check_data, merge_definition_result, take_definition_outcome,
  };
  use std::collections::BTreeMap;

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
      super::format_compact_diagnostic(&compact.definitions[0].diagnostics[0]),
      "error `E_TYPE_MISMATCH` @1.2: type mismatch details (hint: use deftype instead)"
    );
    assert_eq!(
      super::format_compact_diagnostic(&compact.advisories[0]),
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
      advisories: vec![],
    };

    let filtered = super::apply_root_cause_filter(data);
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
}
