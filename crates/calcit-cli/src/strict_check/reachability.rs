use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use calcit_core::ProgramEntries;
use calcit_core::calcit::{CalcitTypeAnnotation, LocatedWarning};
use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner;
use calcit_core::snapshot::{self, FeaturePolicy, SnapshotTarget};

use super::graph::{build_graph_for_roots, record_compiled_reachability, transitive_nodes_from};
use super::types::{DefinitionGraph, EntryCheckContext, EntryContextGuard};

#[derive(Default)]
pub(crate) struct NonJsReachability {
  pub all_non_js: HashSet<String>,
  pub by_entry: HashMap<String, HashSet<String>>,
}

/// Extra roots for the all-definitions scope: every definition of the project namespaces.
/// Dependencies and core are never roots; they are only checked when a root reaches them.
pub struct AllDefsScope {
  /// `(namespace, definition)` roots, sorted so the sequence never depends on Snapshot or HashSet order.
  pub(super) roots: Vec<(String, String)>,
  /// Project namespaces owned by this snapshot (used for namespace-level entry ownership).
  pub(super) project_namespaces: HashSet<String>,
  /// Core builtin placeholders have no Calcit body to preprocess; they are excluded like `--check-only --ns` does.
  pub(super) intrinsics: HashSet<String>,
  /// All entries in the snapshot, starting with the selected entry, so multi-target
  /// projects check each entry's closure and unwired definitions under their true target (#2917).
  pub(super) entry_contexts: Vec<EntryCheckContext>,
  /// Declared `:ffi :target` metadata across all loaded definitions (project + dependencies).
  pub(super) declared_targets: HashMap<String, SnapshotTarget>,
  /// Definitions transitively reachable from any non-JS entry in the snapshot (#3260),
  /// or `None` when a non-JS entry could not be completely resolved so isolation is declined.
  pub(super) non_js_reachability: Option<NonJsReachability>,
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

    let entry_contexts = build_entry_contexts(snapshot, selected_entries)?;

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

  pub(super) fn has_multiple_targets(&self) -> bool {
    let mut targets = Vec::new();
    for ctx in &self.entry_contexts {
      if let Some(target) = ctx.target {
        push_unique_target(&mut targets, target);
      }
    }
    targets.len() >= 2
  }
}

pub(super) fn build_entry_contexts(
  snapshot: &snapshot::Snapshot,
  selected_entries: &ProgramEntries,
) -> Result<Vec<EntryCheckContext>, String> {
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
  Ok(entry_contexts)
}

pub(crate) fn is_js_target(target: Option<SnapshotTarget>) -> bool {
  matches!(target, Some(SnapshotTarget::Browser | SnapshotTarget::Node))
}

pub(super) fn is_non_js_entry(target: Option<SnapshotTarget>, mode: snapshot::SnapshotRunMode) -> bool {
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

pub(super) fn is_isolated_js_ffi_definition(fqn: &str, non_js_reachable: &HashSet<String>) -> bool {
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
  let active_modules: HashSet<String> = snapshot
    .active_entry()
    .map(|entry| {
      if let Some(base_dir) = opts.base_dir {
        let module_folder = calcit_core::project_module_folder(base_dir);
        calcit_core::resolve_effective_module_paths(&entry.modules, base_dir, &module_folder, false)
          .unwrap_or_else(|_| entry.modules.clone())
          .into_iter()
          .collect()
      } else {
        entry.modules.iter().cloned().collect()
      }
    })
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

pub(super) fn push_unique_target(targets: &mut Vec<SnapshotTarget>, target: SnapshotTarget) {
  if !targets.contains(&target) {
    targets.push(target);
  }
}

pub(super) fn collect_schema_declared_targets(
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
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner) => {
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

pub(super) fn single_referenced_js_target(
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
