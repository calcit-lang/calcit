use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use calcit_core::ProgramEntries;
use calcit_core::builtins::effects::{CliRunningMode, current_cli_running_mode, modify_cli_running_mode};
use calcit_core::calcit::{CalcitFnTypeAnnotation, CalcitTypeAnnotation, LocatedWarning, SchemaKind};
use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner;
use calcit_core::snapshot::{self, FeaturePolicy, SnapshotRunMode, SnapshotTarget};
use cirru_edn::EdnTag;
use cirru_parser::Cirru;

use super::checker::{error_diagnostic, push_unique_diagnostic, push_unique_warning, warning_diagnostic};
use super::graph::build_graph_for_roots;
use super::reachability::{build_entry_contexts, is_js_target, schema_declares_js_ffi_feature};
use super::types::{CheckDiagnostic, DefinitionResult, EntryCheckContext, EntryContextGuard};

#[derive(Debug, Clone)]
struct CheckableTest {
  namespace: String,
  definition: String,
  name: String,
  synthetic_definition: String,
  code: Cirru,
  tags: HashSet<String>,
}

impl CheckableTest {
  fn id(&self) -> String {
    format!("{}/{}#{}", self.namespace, self.definition, self.name)
  }

  fn synthetic_fqn(&self) -> String {
    format!("{}/{}", self.namespace, self.synthetic_definition)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TestCheckContext {
  target: Option<SnapshotTarget>,
  running_mode: CliRunningMode,
  feature_policy: BTreeMap<String, FeaturePolicy>,
  type_slots: BTreeMap<String, String>,
}

impl TestCheckContext {
  fn from_entry(entry: &EntryCheckContext) -> Self {
    let running_mode = if is_js_target(entry.target) || entry.mode == SnapshotRunMode::Js {
      CliRunningMode::Js
    } else {
      CliRunningMode::Eval
    };
    Self {
      target: entry.target,
      running_mode,
      feature_policy: entry.feature_policy.iter().map(|(k, v)| (k.clone(), *v)).collect(),
      type_slots: entry.type_slots.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    }
  }

  fn with_target_and_mode(base: &EntryCheckContext, target: Option<SnapshotTarget>, running_mode: CliRunningMode) -> Self {
    Self {
      target,
      running_mode,
      feature_policy: base.feature_policy.iter().map(|(k, v)| (k.clone(), *v)).collect(),
      type_slots: base.type_slots.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    }
  }
}

struct ProgramSnapshotRestoreGuard<'a> {
  prev_program_data: Option<program::ProgramCodeData>,
  original_snapshot: &'a snapshot::Snapshot,
}

impl<'a> ProgramSnapshotRestoreGuard<'a> {
  fn install(original_snapshot: &'a snapshot::Snapshot, temp_snapshot: &snapshot::Snapshot) -> Result<Self, String> {
    let next_data = program::extract_program_data(temp_snapshot)?;
    let prev_data = {
      let mut prgm = program::PROGRAM_CODE_DATA.write().expect("open program data");
      std::mem::replace(&mut *prgm, next_data)
    };
    program::register_program_source(temp_snapshot);
    Ok(Self {
      prev_program_data: Some(prev_data),
      original_snapshot,
    })
  }
}

impl Drop for ProgramSnapshotRestoreGuard<'_> {
  fn drop(&mut self) {
    if let Some(prev_data) = self.prev_program_data.take()
      && let Ok(mut prgm) = program::PROGRAM_CODE_DATA.write()
    {
      *prgm = prev_data;
    }
    program::register_program_source(self.original_snapshot);
  }
}

struct RunningModeRestoreGuard(CliRunningMode);

impl RunningModeRestoreGuard {
  fn capture() -> Self {
    Self(current_cli_running_mode())
  }
}

impl Drop for RunningModeRestoreGuard {
  fn drop(&mut self) {
    let _ = modify_cli_running_mode(self.0);
  }
}

fn synthetic_test_fn_schema() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::from([EdnTag::from("state"), EdnTag::from("io")])),
  })))
}

fn collect_project_attached_tests(snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) -> Vec<CheckableTest> {
  let mut namespaces = snapshot
    .files
    .keys()
    .filter(|ns| project_namespaces.contains(*ns))
    .cloned()
    .collect::<Vec<_>>();
  namespaces.sort();

  let mut tests = Vec::new();
  for namespace in namespaces {
    let Some(file) = snapshot.files.get(&namespace) else {
      continue;
    };
    let mut definitions = file.defs.keys().cloned().collect::<Vec<_>>();
    definitions.sort();
    for definition in definitions {
      let Some(entry) = file.defs.get(&definition) else {
        continue;
      };
      for test in &entry.tests {
        tests.push(CheckableTest {
          namespace: namespace.clone(),
          definition: definition.clone(),
          name: test.name.clone(),
          synthetic_definition: String::new(),
          code: test.code.clone(),
          tags: test
            .tags
            .iter()
            .map(|tag| tag.ref_str().trim_start_matches(':').to_owned())
            .collect(),
        });
      }
    }
  }

  tests.sort_by_key(CheckableTest::id);

  let mut used_names_by_ns: HashMap<String, HashSet<String>> = HashMap::new();
  for (index, test) in tests.iter_mut().enumerate() {
    let used = used_names_by_ns.entry(test.namespace.clone()).or_insert_with(|| {
      snapshot
        .files
        .get(&test.namespace)
        .map(|file| file.defs.keys().cloned().collect())
        .unwrap_or_default()
    });
    let mut synthetic = format!("&calcit:check-test:{index}");
    while !used.insert(synthetic.clone()) {
      synthetic.push('_');
    }
    test.synthetic_definition = synthetic;
  }

  tests
}

fn build_test_snapshot(snapshot: &snapshot::Snapshot, tests: &[CheckableTest]) -> snapshot::Snapshot {
  let mut temp = snapshot.clone();
  let schema = synthetic_test_fn_schema();
  for test in tests {
    if let Some(file) = temp.files.get_mut(&test.namespace) {
      let code = Cirru::List(vec![
        Cirru::leaf("defn"),
        Cirru::Leaf(Arc::from(test.synthetic_definition.as_str())),
        Cirru::List(vec![]),
        test.code.clone(),
        Cirru::leaf("&unit"),
      ]);
      let mut entry = snapshot::CodeEntry::from_code(code);
      entry.schema = schema.clone();
      file.defs.insert(test.synthetic_definition.clone(), entry);
    }
  }
  temp
}

struct EntryOwnershipIndex {
  def_owners: HashMap<String, BTreeSet<usize>>,
  ns_owners: HashMap<String, BTreeSet<usize>>,
}

impl EntryOwnershipIndex {
  fn build(entry_contexts: &[EntryCheckContext], project_namespaces: &HashSet<String>) -> Self {
    let mut def_owners: HashMap<String, BTreeSet<usize>> = HashMap::new();
    let mut ns_owners: HashMap<String, BTreeSet<usize>> = HashMap::new();
    if entry_contexts.len() <= 1 {
      return Self { def_owners, ns_owners };
    }
    let include_core = project_namespaces.iter().any(|ns| calcit_core::calcit::is_bundled_core_ns(ns));
    for (idx, ctx) in entry_contexts.iter().enumerate() {
      let mut roots = vec![(ctx.init_ns.clone(), ctx.init_def.clone())];
      let reload = (ctx.reload_ns.clone(), ctx.reload_def.clone());
      if !roots.contains(&reload) {
        roots.push(reload);
      }
      if let Ok((graph, _)) = build_graph_for_roots(&roots, include_core, None) {
        for fqn in graph.keys() {
          def_owners.entry(fqn.clone()).or_default().insert(idx);
          if let Some((ns, _)) = fqn.rsplit_once('/')
            && project_namespaces.contains(ns)
          {
            ns_owners.entry(ns.to_owned()).or_default().insert(idx);
          }
        }
      }
    }
    Self { def_owners, ns_owners }
  }

  fn unique_entry_for(&self, ns: &str, def: &str) -> Option<usize> {
    let fqn = format!("{ns}/{def}");
    if let Some(owners) = self.def_owners.get(&fqn)
      && owners.len() == 1
    {
      return owners.iter().next().copied();
    }
    if let Some(owners) = self.ns_owners.get(ns)
      && owners.len() == 1
    {
      return owners.iter().next().copied();
    }
    None
  }
}

fn is_js_entry(ctx: &EntryCheckContext) -> bool {
  is_js_target(ctx.target) || ctx.mode == SnapshotRunMode::Js
}

fn is_native_entry(ctx: &EntryCheckContext) -> bool {
  matches!(ctx.target, Some(SnapshotTarget::Native)) || (ctx.target.is_none() && ctx.mode == SnapshotRunMode::Native)
}

fn resolve_test_check_context(
  test: &CheckableTest,
  snapshot: &snapshot::Snapshot,
  entry_contexts: &[EntryCheckContext],
  ownership: &EntryOwnershipIndex,
) -> TestCheckContext {
  let default_ctx = &entry_contexts[0];
  let has = |tag: &str| test.tags.contains(tag);
  let owned_idx = ownership.unique_entry_for(&test.namespace, &test.definition);

  if has("browser") {
    if let Some(ctx) = entry_contexts.iter().find(|ctx| ctx.target == Some(SnapshotTarget::Browser)) {
      return TestCheckContext::from_entry(ctx);
    }
    if let Some(ctx) = entry_contexts.iter().find(|ctx| is_js_entry(ctx)) {
      return TestCheckContext::with_target_and_mode(ctx, Some(SnapshotTarget::Browser), CliRunningMode::Js);
    }
    return TestCheckContext::with_target_and_mode(default_ctx, Some(SnapshotTarget::Browser), CliRunningMode::Js);
  }

  if has("node") {
    if let Some(ctx) = entry_contexts.iter().find(|ctx| ctx.target == Some(SnapshotTarget::Node)) {
      return TestCheckContext::from_entry(ctx);
    }
    if let Some(ctx) = entry_contexts.iter().find(|ctx| is_js_entry(ctx)) {
      return TestCheckContext::with_target_and_mode(ctx, Some(SnapshotTarget::Node), CliRunningMode::Js);
    }
    return TestCheckContext::with_target_and_mode(default_ctx, Some(SnapshotTarget::Node), CliRunningMode::Js);
  }

  if has("js") || has("js-only") || has("js-ffi") {
    if let Some(idx) = owned_idx
      && is_js_entry(&entry_contexts[idx])
    {
      return TestCheckContext::from_entry(&entry_contexts[idx]);
    }
    if let Some(ctx) = entry_contexts.iter().find(|ctx| is_js_entry(ctx)) {
      return TestCheckContext::from_entry(ctx);
    }
    return TestCheckContext::with_target_and_mode(default_ctx, Some(SnapshotTarget::Browser), CliRunningMode::Js);
  }

  if has("wasm") || has("wasm-only") || has("wasi-only") {
    if let Some(ctx) = entry_contexts.iter().find(|ctx| ctx.target == Some(SnapshotTarget::Wasm)) {
      return TestCheckContext::from_entry(ctx);
    }
    return TestCheckContext::with_target_and_mode(default_ctx, Some(SnapshotTarget::Wasm), CliRunningMode::Eval);
  }

  if has("server") {
    if let Some(ctx) = entry_contexts.iter().find(|ctx| ctx.name == "server") {
      return TestCheckContext::from_entry(ctx);
    }
    if let Some(ctx) = entry_contexts
      .iter()
      .find(|ctx| is_native_entry(ctx) || ctx.target == Some(SnapshotTarget::Node))
    {
      return TestCheckContext::from_entry(ctx);
    }
    return TestCheckContext::from_entry(default_ctx);
  }

  if has("native") || has("native-only") {
    if let Some(ctx) = entry_contexts.iter().find(|ctx| is_native_entry(ctx)) {
      return TestCheckContext::from_entry(ctx);
    }
    return TestCheckContext::with_target_and_mode(default_ctx, Some(SnapshotTarget::Native), CliRunningMode::Eval);
  }

  // Untagged / portable test: respect the owning definition's declared target, `:js-ffi`, or entry owner.
  if let Some(code_entry) = snapshot.files.get(&test.namespace).and_then(|file| file.defs.get(&test.definition)) {
    if let Some(ffi) = &code_entry.ffi
      && let Ok(Some(target)) = snapshot::parse_ffi_target(ffi)
    {
      if let Some(ctx) = entry_contexts.iter().find(|ctx| ctx.target == Some(target)) {
        return TestCheckContext::from_entry(ctx);
      }
      let mode = if is_js_target(Some(target)) {
        CliRunningMode::Js
      } else {
        CliRunningMode::Eval
      };
      return TestCheckContext::with_target_and_mode(default_ctx, Some(target), mode);
    }
    if !runner::preprocess::static_core_mode() && schema_declares_js_ffi_feature(code_entry.schema.as_ref()) {
      if let Some(idx) = owned_idx
        && is_js_entry(&entry_contexts[idx])
      {
        return TestCheckContext::from_entry(&entry_contexts[idx]);
      }
      if let Some(ctx) = entry_contexts.iter().find(|ctx| is_js_entry(ctx)) {
        return TestCheckContext::from_entry(ctx);
      }
      return TestCheckContext::with_target_and_mode(default_ctx, Some(SnapshotTarget::Browser), CliRunningMode::Js);
    }
  }

  if let Some(idx) = owned_idx {
    return TestCheckContext::from_entry(&entry_contexts[idx]);
  }

  TestCheckContext::from_entry(default_ctx)
}

fn remap_test_diagnostic(test: &CheckableTest, mut diagnostic: CheckDiagnostic) -> CheckDiagnostic {
  let synthetic_fqn = test.synthetic_fqn();
  let test_id = test.id();
  let test_def_label = format!("{}#{}", test.definition, test.name);
  if diagnostic.definition == synthetic_fqn {
    diagnostic.definition = test_id;
    if diagnostic.path.first() == Some(&3) {
      diagnostic.path.remove(0);
    }
  }
  if diagnostic.message.contains(&test.synthetic_definition) {
    diagnostic.message = diagnostic.message.replace(&test.synthetic_definition, &test_def_label);
  }
  diagnostic
}

fn compile_single_test_pass(test: &CheckableTest) -> (Vec<CheckDiagnostic>, Vec<LocatedWarning>) {
  let synthetic_fqn = test.synthetic_fqn();
  let warnings = RefCell::new(Vec::new());
  let outcome =
    runner::preprocess::ensure_ns_def_compiled(&test.namespace, &test.synthetic_definition, &warnings, &CallStackList::default());
  runner::preprocess::drop_macro_owned_proof_warnings(&warnings, 0);

  let (blocking_advisories, rest_advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());

  let mut diagnostics = Vec::new();
  for warning in warnings.borrow().iter() {
    push_unique_diagnostic(&mut diagnostics, remap_test_diagnostic(test, warning_diagnostic(warning)));
  }
  if let Err(error) = outcome {
    for warning in error.warnings.iter() {
      push_unique_diagnostic(&mut diagnostics, remap_test_diagnostic(test, warning_diagnostic(warning)));
    }
    push_unique_diagnostic(
      &mut diagnostics,
      remap_test_diagnostic(test, error_diagnostic(&error, &synthetic_fqn)),
    );
  }
  for blocking in &blocking_advisories {
    let mut diag = warning_diagnostic(blocking);
    diag.severity = "error";
    push_unique_diagnostic(&mut diagnostics, remap_test_diagnostic(test, diag));
  }

  (diagnostics, rest_advisories)
}

pub(super) fn check_attached_tests(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  selected_entries: &ProgramEntries,
) -> Result<(Vec<DefinitionResult>, Vec<LocatedWarning>), String> {
  let tests = collect_project_attached_tests(snapshot, project_namespaces);
  if tests.is_empty() {
    return Ok((Vec::new(), Vec::new()));
  }

  let entry_contexts = build_entry_contexts(snapshot, selected_entries)?;
  let ownership = EntryOwnershipIndex::build(&entry_contexts, project_namespaces);

  // Preserve any advisories already queued before test checking.
  let saved_advisories = runner::preprocess::take_advisories();
  let _context_guard = EntryContextGuard::capture(&entry_contexts[0].feature_policy);
  let _mode_guard = RunningModeRestoreGuard::capture();

  let temp_snapshot = build_test_snapshot(snapshot, &tests);
  let _snapshot_guard = ProgramSnapshotRestoreGuard::install(snapshot, &temp_snapshot)?;

  // Group tests by resolved checking context so each group shares one clean compiled cache.
  let mut groups: Vec<(TestCheckContext, Vec<&CheckableTest>)> = Vec::new();
  for test in &tests {
    let ctx = resolve_test_check_context(test, snapshot, &entry_contexts, &ownership);
    if let Some((_, bucket)) = groups.iter_mut().find(|(existing, _)| existing == &ctx) {
      bucket.push(test);
    } else {
      groups.push((ctx, vec![test]));
    }
  }

  let mut results = Vec::with_capacity(tests.len());
  let mut collected_advisories = Vec::new();

  for (ctx, group_tests) in groups {
    program::configure_entry_target(ctx.target);
    let feature_policy_map: HashMap<String, FeaturePolicy> = ctx.feature_policy.into_iter().collect();
    program::configure_entry_feature_policy(&feature_policy_map);
    let type_slots_map: HashMap<String, String> = ctx.type_slots.into_iter().collect();
    calcit_core::calcit::configure_entry_type_slots(&type_slots_map)
      .map_err(|message| format!("attached tests type-slots: {message}"))?;
    modify_cli_running_mode(ctx.running_mode)?;

    runner::preprocess::with_restored_compiled_program(|| {
      for test in group_tests {
        let checkpoint = program::checkpoint_compiled_program();
        let (mut diagnostics, advisories) = compile_single_test_pass(test);
        for advisory in advisories {
          push_unique_warning(&mut collected_advisories, advisory);
        }

        if diagnostics.is_empty() && runner::preprocess::default_proof_enabled() {
          let proof_checkpoint = program::checkpoint_compiled_program();
          program::remove_compiled_def(&test.namespace, &test.synthetic_definition);
          let (proof_diagnostics, _) = runner::preprocess::with_default_proof(|| compile_single_test_pass(test));
          for diag in proof_diagnostics {
            push_unique_diagnostic(&mut diagnostics, diag);
          }
          drop(proof_checkpoint);
        }

        if diagnostics.is_empty() {
          checkpoint.commit();
          // Never leave synthetic test wrappers in the compiled cache.
          program::remove_compiled_def(&test.namespace, &test.synthetic_definition);
          results.push(DefinitionResult {
            definition: test.id(),
            status: "passed",
            blocked_by: Vec::new(),
            diagnostics: Vec::new(),
          });
        } else {
          drop(checkpoint);
          results.push(DefinitionResult {
            definition: test.id(),
            status: "failed",
            blocked_by: Vec::new(),
            diagnostics,
          });
        }
      }
    });
  }

  for advisory in saved_advisories {
    runner::preprocess::push_advisory(advisory);
  }

  results.sort_by(|a, b| a.definition.cmp(&b.definition));
  Ok((results, collected_advisories))
}

/// Statically preprocess and type-check definition-attached `:tests` blocks in plain `--check-only` mode.
pub fn check_attached_tests_plain(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  selected_entries: &ProgramEntries,
  emit_output: bool,
) -> Result<(), String> {
  let (results, advisories) = check_attached_tests(snapshot, project_namespaces, selected_entries)?;
  if results.is_empty() {
    return Ok(());
  }

  let failed: Vec<&DefinitionResult> = results.iter().filter(|result| result.status != "passed").collect();
  if !failed.is_empty() {
    eprintln!(
      "\n✗ Attached test check failed ({} of {} test(s) failed):",
      failed.len(),
      results.len()
    );
    for result in &failed {
      eprintln!("\n  ✗ {}", result.definition);
      for diag in &result.diagnostics {
        let code = diag.code.as_deref().unwrap_or("unclassified");
        let loc = if diag.path.is_empty() {
          diag.definition.clone()
        } else {
          let path = diag.path.iter().map(u16::to_string).collect::<Vec<_>>().join(".");
          format!("{}@{path}", diag.definition)
        };
        eprintln!("    [{}] {}: {}", code, loc, diag.message);
        if let Some(hint) = &diag.hint {
          eprintln!("    hint: {hint}");
        }
      }
    }
    return Err(format!(
      "Attached test check failed: {} of {} test(s) failed",
      failed.len(),
      results.len()
    ));
  }

  if emit_output {
    println!("  ✓ {} attached test(s) checked", results.len());
    if !advisories.is_empty() {
      eprintln!("\nNotes: ({} notes from attached tests, the check still passes)", advisories.len());
      LocatedWarning::print_list(&advisories);
    }
  }
  Ok(())
}
