mod js_backend;
mod wasm_backend;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use calcit::calcit::LocatedWarning;
use calcit::call_stack::CallStackList;
use calcit::cli_args::TestCommand;
use calcit::{program, runner, snapshot, util};
use calcit_cli::{ProgramOutputGuard, cli_handlers};
use cirru_parser::Cirru;
use colored::Colorize;

use super::examples::generated_zero_arg_fn_schema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum TestBackend {
  Native,
  Js,
  Wasm,
}

impl TestBackend {
  pub(crate) fn as_str(self) -> &'static str {
    match self {
      Self::Native => "native",
      Self::Js => "js",
      Self::Wasm => "wasm",
    }
  }
}

#[derive(Debug, Clone)]
pub(crate) struct RunnableTest {
  pub(crate) namespace: String,
  pub(crate) definition: String,
  pub(crate) name: String,
  pub(crate) synthetic_definition: String,
  pub(crate) code: Cirru,
  pub(crate) tags: HashSet<String>,
  pub(crate) expect_trap: Option<String>,
}

impl RunnableTest {
  pub(crate) fn id(&self) -> String {
    format!("{}/{}#{}", self.namespace, self.definition, self.name)
  }
}

#[derive(Debug, Clone)]
pub(crate) struct BackendTestOutcome {
  pub(crate) status: &'static str,
  pub(crate) duration_ms: Option<f64>,
  pub(crate) error: Option<String>,
  pub(crate) skip_reason: Option<String>,
}

impl BackendTestOutcome {
  pub(crate) fn passed(duration_ms: f64) -> Self {
    Self {
      status: "passed",
      duration_ms: Some(duration_ms),
      error: None,
      skip_reason: None,
    }
  }

  pub(crate) fn failed(duration_ms: f64, error: String) -> Self {
    Self {
      status: "failed",
      duration_ms: Some(duration_ms),
      error: Some(error),
      skip_reason: None,
    }
  }
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct TestReportRow {
  pub(crate) id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) backend: Option<&'static str>,
  pub(crate) status: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) duration_ms: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) error: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) skip_reason: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct BackendTestSummary {
  pub(crate) backend: &'static str,
  pub(crate) selected: usize,
  pub(crate) executed: usize,
  pub(crate) passed: usize,
  pub(crate) failed: usize,
  pub(crate) skipped: usize,
  pub(crate) duration_ms: f64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ExcludedSummary {
  pub(crate) entry_scope: usize,
  pub(crate) target_scope: usize,
  pub(crate) explicit_filter: usize,
  pub(crate) backend: usize,
}

impl ExcludedSummary {
  pub(crate) fn total(&self) -> usize {
    self.entry_scope + self.target_scope + self.explicit_filter + self.backend
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.total() == 0
  }

  pub(crate) fn format_human(&self) -> String {
    let mut parts = Vec::new();
    if self.entry_scope > 0 {
      parts.push(format!("{} entry-scope", self.entry_scope));
    }
    if self.target_scope > 0 {
      parts.push(format!("{} target-scope", self.target_scope));
    }
    if self.explicit_filter > 0 {
      parts.push(format!("{} explicit-filter", self.explicit_filter));
    }
    if self.backend > 0 {
      parts.push(format!("{} backend", self.backend));
    }
    parts.join(", ")
  }
}

#[derive(Debug, Clone)]
pub(crate) struct EntryScopeInfo {
  pub(crate) entry: String,
  pub(crate) entry_target: Option<&'static str>,
  pub(crate) entry_scoped: bool,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct TestReport {
  pub(crate) schema_version: u32,
  pub(crate) command: &'static str,
  pub(crate) mode: &'static str,
  pub(crate) detail: &'static str,
  pub(crate) backend: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) entry: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) entry_target: Option<&'static str>,
  pub(crate) entry_scoped: bool,
  pub(crate) selected: usize,
  pub(crate) executed: usize,
  pub(crate) passed: usize,
  pub(crate) failed: usize,
  pub(crate) skipped: usize,
  #[serde(skip_serializing_if = "ExcludedSummary::is_empty")]
  pub(crate) excluded: ExcludedSummary,
  pub(crate) duration_ms: f64,
  pub(crate) backends: Vec<BackendTestSummary>,
  pub(crate) tests: Vec<TestReportRow>,
}

pub(crate) fn parse_backends(raw: &str) -> Result<Vec<TestBackend>, String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err("Invalid --backend value: expected native, js, wasm, all, or a comma-separated list".to_owned());
  }
  if trimmed == "all" {
    return Ok(vec![TestBackend::Native, TestBackend::Js, TestBackend::Wasm]);
  }
  let mut backends = Vec::new();
  let mut seen = HashSet::new();
  for token in trimmed.split(',') {
    let item = token.trim();
    let parsed = match item {
      "native" => TestBackend::Native,
      "js" => TestBackend::Js,
      "wasm" => TestBackend::Wasm,
      "all" => {
        return Err("Invalid --backend value: `all` cannot be combined with other backends".to_owned());
      }
      _ => {
        return Err(format!(
          "Unsupported --backend '{item}'. Expected native, js, wasm, all, or a comma-separated list of native,js,wasm."
        ));
      }
    };
    if !seen.insert(parsed) {
      return Err(format!("Duplicate backend '{item}' in --backend '{raw}'"));
    }
    backends.push(parsed);
  }
  Ok(backends)
}

/// Collect project namespaces statically reachable from the active entry's
/// `init-fn` and `reload-fn` via `:require` imports.
pub(crate) fn collect_entry_reachable_namespaces(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
) -> HashSet<String> {
  let Ok(active_entry) = snapshot.active_entry() else {
    return HashSet::new();
  };
  let mut stack = Vec::new();
  for entry_fn in [&active_entry.init_fn, &active_entry.reload_fn] {
    if let Ok((ns, _)) = util::string::extract_ns_def(entry_fn)
      && snapshot.files.contains_key(&ns)
    {
      stack.push(ns);
    }
  }
  let mut visited = HashSet::new();
  while let Some(ns) = stack.pop() {
    if !visited.insert(ns.clone()) {
      continue;
    }
    let Some(file) = snapshot.files.get(&ns) else {
      continue;
    };
    if let Ok(imports) = program::extract_import_map(&file.ns.code, &ns) {
      for rule in imports.values() {
        let target_ns = match rule.as_ref() {
          program::ImportRule::NsAs(target) | program::ImportRule::NsReferDef(target, _) | program::ImportRule::NsDefault(target) => {
            target.as_ref()
          }
        };
        if snapshot.files.contains_key(target_ns) && !visited.contains(target_ns) {
          stack.push(target_ns.to_owned());
        }
      }
    }
  }
  visited.retain(|ns| project_namespaces.contains(ns));
  visited
}

/// Classify whether a test's explicit target tags are incompatible with the
/// active entry's declared `:target`.
pub(crate) fn classify_entry_target_exclusion(
  tags: &HashSet<String>,
  active_entry_target: Option<snapshot::SnapshotTarget>,
) -> Option<String> {
  let target = active_entry_target?;
  let has = |tag: &str| tags.contains(tag);
  match target {
    snapshot::SnapshotTarget::Native => {
      if has("browser") {
        Some("entry target :native excludes :browser test".to_owned())
      } else if has("node") {
        Some("entry target :native excludes :node test".to_owned())
      } else if has("js-only") {
        Some("entry target :native excludes :js-only test".to_owned())
      } else if has("js-ffi") {
        Some("entry target :native excludes :js-ffi test".to_owned())
      } else if has("wasm-only") {
        Some("entry target :native excludes :wasm-only test".to_owned())
      } else if has("wasi-only") {
        Some("entry target :native excludes :wasi-only test".to_owned())
      } else {
        None
      }
    }
    snapshot::SnapshotTarget::Browser => {
      if has("node") {
        Some("entry target :browser excludes :node test".to_owned())
      } else if has("native-only") {
        Some("entry target :browser excludes :native-only test".to_owned())
      } else if has("wasm-only") {
        Some("entry target :browser excludes :wasm-only test".to_owned())
      } else if has("wasi-only") {
        Some("entry target :browser excludes :wasi-only test".to_owned())
      } else {
        None
      }
    }
    snapshot::SnapshotTarget::Node => {
      if has("browser") {
        Some("entry target :node excludes :browser test".to_owned())
      } else if has("native-only") {
        Some("entry target :node excludes :native-only test".to_owned())
      } else if has("wasm-only") {
        Some("entry target :node excludes :wasm-only test".to_owned())
      } else if has("wasi-only") {
        Some("entry target :node excludes :wasi-only test".to_owned())
      } else {
        None
      }
    }
    snapshot::SnapshotTarget::Wasm => {
      if has("browser") {
        Some("entry target :wasm excludes :browser test".to_owned())
      } else if has("node") {
        Some("entry target :wasm excludes :node test".to_owned())
      } else if has("native-only") {
        Some("entry target :wasm excludes :native-only test".to_owned())
      } else if has("js-only") {
        Some("entry target :wasm excludes :js-only test".to_owned())
      } else if has("js-ffi") {
        Some("entry target :wasm excludes :js-ffi test".to_owned())
      } else {
        None
      }
    }
  }
}

/// Classify whether a test should be explicitly skipped on the target backend.
///
/// In single-backend `--backend native` mode without a declared entry `:target`,
/// `:js-ffi` / `:browser` / `:node` tests are NOT skipped so existing native
/// tests (including negative native runtime boundary checks) retain 100%
/// backward compatibility. In multi-backend mode (e.g. `--backend all`), or
/// when an entry declares an explicit `:target`, JS-host tests are skipped on
/// `native` and `wasm` while running on `js`.
pub(crate) fn classify_backend_skip(
  test: &RunnableTest,
  backend: TestBackend,
  multi_backend: bool,
  active_entry_target: Option<snapshot::SnapshotTarget>,
) -> Option<String> {
  let has = |tag: &str| test.tags.contains(tag);
  let skip_js_host_on_native = multi_backend || active_entry_target.is_some();
  match backend {
    TestBackend::Native => {
      if has("js-only") {
        Some("backend-scoped tag :js-only".to_owned())
      } else if has("wasm-only") {
        Some("backend-scoped tag :wasm-only".to_owned())
      } else if has("wasi-only") {
        Some("backend-scoped tag :wasi-only".to_owned())
      } else if skip_js_host_on_native && has("js-ffi") {
        Some("backend-scoped tag :js-ffi requires JS host".to_owned())
      } else if skip_js_host_on_native && has("browser") {
        Some("backend-scoped tag :browser requires JS host".to_owned())
      } else if skip_js_host_on_native && has("node") {
        Some("backend-scoped tag :node requires JS host".to_owned())
      } else {
        None
      }
    }
    TestBackend::Js => {
      if has("native-only") {
        Some("backend-scoped tag :native-only".to_owned())
      } else if has("wasm-only") {
        Some("backend-scoped tag :wasm-only".to_owned())
      } else if has("wasi-only") {
        Some("backend-scoped tag :wasi-only".to_owned())
      } else if has("macro-runtime") {
        Some("backend-scoped tag :macro-runtime is unavailable on js".to_owned())
      } else {
        None
      }
    }
    TestBackend::Wasm => {
      if has("native-only") {
        Some("backend-scoped tag :native-only".to_owned())
      } else if has("js-only") {
        Some("backend-scoped tag :js-only".to_owned())
      } else if has("wasi-only") {
        Some("backend-scoped tag :wasi-only".to_owned())
      } else if has("js-ffi") {
        Some("backend-scoped tag :js-ffi is unavailable on wasm".to_owned())
      } else if has("browser") {
        Some("backend-scoped tag :browser requires JS host".to_owned())
      } else if has("node") {
        Some("backend-scoped tag :node requires JS host".to_owned())
      } else if has("macro-runtime") {
        Some("backend-scoped tag :macro-runtime is unavailable on wasm".to_owned())
      } else {
        None
      }
    }
  }
}

fn emit_test_report(format: cli_handlers::StructuredOutputFormat, report: &TestReport) {
  let json = serde_json::to_string(report).expect("test report should serialize");
  if let Err(error) = format.print_json_text(&json) {
    eprintln!("{error}");
  }
}

#[cfg(test)]
pub(crate) fn make_test_report(
  mode: &'static str,
  tests: &[RunnableTest],
  passed: usize,
  failed: usize,
  duration_ms: f64,
  summary_only: bool,
  rows: Vec<TestReportRow>,
) -> TestReport {
  make_multi_backend_test_report(
    mode,
    "native".to_owned(),
    None,
    tests.len(),
    ExcludedSummary::default(),
    duration_ms,
    summary_only,
    vec![BackendTestSummary {
      backend: "native",
      selected: tests.len(),
      executed: passed + failed,
      passed,
      failed,
      skipped: 0,
      duration_ms,
    }],
    rows,
  )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_multi_backend_test_report(
  mode: &'static str,
  backend: String,
  entry_scope: Option<&EntryScopeInfo>,
  selected: usize,
  excluded: ExcludedSummary,
  duration_ms: f64,
  summary_only: bool,
  backends: Vec<BackendTestSummary>,
  rows: Vec<TestReportRow>,
) -> TestReport {
  let executed = backends.iter().map(|b| b.executed).sum();
  let passed = backends.iter().map(|b| b.passed).sum();
  let failed = backends.iter().map(|b| b.failed).sum();
  let skipped = backends.iter().map(|b| b.skipped).sum();
  TestReport {
    schema_version: 1,
    command: "test",
    mode,
    detail: if summary_only { "summary" } else { "full" },
    backend,
    entry: entry_scope.map(|info| info.entry.clone()),
    entry_target: entry_scope.and_then(|info| info.entry_target),
    entry_scoped: entry_scope.is_some_and(|info| info.entry_scoped),
    selected,
    executed,
    passed,
    failed,
    skipped,
    excluded,
    duration_ms,
    backends,
    tests: rows,
  }
}

fn resolve_test_scope(options: &TestCommand) -> Result<Option<(String, Option<String>)>, String> {
  if options.target.is_some() && (options.ns.is_some() || options.definition.is_some()) {
    return Err("Cannot combine positional test target with `--ns` or `--def`.".to_owned());
  }
  if let Some(target) = options.target.as_deref() {
    return parse_test_scope(target).map(Some);
  }
  match (&options.ns, &options.definition) {
    (None, None) => Ok(None),
    (None, Some(_)) => Err("`--def` requires `--ns`.".to_owned()),
    (Some(ns), def) => {
      if ns.trim().is_empty() {
        return Err("`--ns` must not be empty.".to_owned());
      }
      if let Some(def) = def
        && def.trim().is_empty()
      {
        return Err("`--def` must not be empty.".to_owned());
      }
      Ok(Some((ns.clone(), def.clone())))
    }
  }
}

pub(crate) fn run_tests(
  options: &TestCommand,
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
) -> Result<(), String> {
  let output_format = cli_handlers::StructuredOutputFormat::parse(&options.format, "test")?;
  let backends = parse_backends(&options.backend)?;
  let multi_backend = backends.len() > 1;
  let structured_mode = output_format != cli_handlers::StructuredOutputFormat::Human;
  let _output_guard = ProgramOutputGuard::new(structured_mode, options.summary_only);

  let scope = resolve_test_scope(options)?;
  if let Some((namespace, definition)) = &scope {
    let file = snapshot
      .files
      .get(namespace)
      .ok_or_else(|| format!("Test namespace `{namespace}` not found"))?;
    if let Some(definition) = definition
      && !file.defs.contains_key(definition)
    {
      return Err(format!("Test definition `{namespace}/{definition}` not found"));
    }
  }
  let affected_ids = if options.affected.is_empty() {
    None
  } else {
    Some(resolve_affected_definition_ids(&options.affected, snapshot)?)
  };
  let active_entry_name = snapshot.active_entry_name().to_owned();
  let active_entry_target = snapshot.active_entry().ok().and_then(|entry| entry.target);
  let entry_scoped = scope.is_none() && (options.entry.is_some() || snapshot.entries.len() > 1);
  let entry_reachable_namespaces = entry_scoped.then(|| collect_entry_reachable_namespaces(snapshot, project_namespaces));
  let entry_scope_info = EntryScopeInfo {
    entry: active_entry_name,
    entry_target: active_entry_target.map(snapshot::SnapshotTarget::as_str),
    entry_scoped,
  };

  let required_tags = options.tag.iter().map(|tag| tag.trim_start_matches(':')).collect::<HashSet<_>>();
  let excluded_tags = options
    .exclude_tag
    .iter()
    .map(|tag| tag.trim_start_matches(':'))
    .collect::<HashSet<_>>();
  let mut tests = Vec::new();
  let mut excluded = ExcludedSummary::default();

  let mut namespaces = snapshot.files.keys().collect::<Vec<_>>();
  namespaces.sort();
  for namespace in namespaces {
    if scope.is_none() && !project_namespaces.contains(namespace) {
      continue;
    }
    if let Some((scope_ns, _)) = &scope
      && namespace != scope_ns
    {
      continue;
    }
    let file = snapshot.files.get(namespace).expect("namespace key should exist");
    if let Some(reachable) = &entry_reachable_namespaces
      && !reachable.contains(namespace)
    {
      excluded.entry_scope += file.defs.values().map(|def| def.tests.len()).sum::<usize>();
      continue;
    }
    let mut definitions = file.defs.keys().collect::<Vec<_>>();
    definitions.sort();
    for definition in definitions {
      if let Some((_, Some(scope_def))) = &scope
        && definition != scope_def
      {
        continue;
      }
      let entry = file.defs.get(definition).expect("definition key should exist");
      for test in &entry.tests {
        if options.name.as_ref().is_some_and(|name| name != &test.name) {
          excluded.explicit_filter += 1;
          continue;
        }
        if !required_tags.iter().all(|tag| test.tags.iter().any(|item| item.ref_str() == *tag)) {
          excluded.explicit_filter += 1;
          continue;
        }
        if excluded_tags.iter().any(|tag| test.tags.iter().any(|item| item.ref_str() == *tag)) {
          excluded.explicit_filter += 1;
          continue;
        }
        let tags: HashSet<String> = test
          .tags
          .iter()
          .map(|tag| tag.ref_str().trim_start_matches(':').to_owned())
          .collect();
        if scope.is_none() && classify_entry_target_exclusion(&tags, active_entry_target).is_some() {
          excluded.target_scope += 1;
          continue;
        }
        tests.push(RunnableTest {
          namespace: namespace.clone(),
          definition: definition.clone(),
          name: test.name.clone(),
          synthetic_definition: String::new(),
          code: test.code.clone(),
          tags,
          expect_trap: test.expect_trap.clone(),
        });
      }
    }
  }

  tests.sort_by_key(RunnableTest::id);
  if options.list && options.affected.is_empty() {
    emit_list_result(
      output_format,
      structured_mode,
      options,
      &backends,
      &entry_scope_info,
      &excluded,
      &tests,
    );
    return Ok(());
  }
  if tests.is_empty() {
    if structured_mode {
      let summaries = backends
        .iter()
        .map(|b| BackendTestSummary {
          backend: b.as_str(),
          selected: 0,
          executed: 0,
          passed: 0,
          failed: 0,
          skipped: 0,
          duration_ms: 0.0,
        })
        .collect();
      emit_test_report(
        output_format,
        &make_multi_backend_test_report(
          if options.list { "list" } else { "run" },
          options.backend.clone(),
          Some(&entry_scope_info),
          0,
          excluded.clone(),
          0.0,
          options.summary_only,
          summaries,
          vec![],
        ),
      );
    }
    if let Some(error) = no_tests_matched_error(options) {
      return Err(error);
    }
    if !structured_mode {
      println!("No tests matched.");
      if !excluded.is_empty() {
        println!("Excluded/skipped: {}", excluded.format_human());
      }
    }
    return Ok(());
  }

  // Assign deterministic synthetic names for all selected tests.
  let mut used_names_by_ns: HashMap<String, HashSet<String>> = HashMap::new();
  for (index, test) in tests.iter_mut().enumerate() {
    let used = used_names_by_ns.entry(test.namespace.clone()).or_insert_with(|| {
      snapshot
        .files
        .get(&test.namespace)
        .map(|file| file.defs.keys().cloned().collect())
        .unwrap_or_default()
    });
    let mut synthetic = format!("&calcit:test:{index}");
    while !used.insert(synthetic.clone()) {
      synthetic.push('_');
    }
    test.synthetic_definition = synthetic;
  }

  // Prepare native temporary snapshot (also used for `--affected` dependency resolution).
  let mut native_snapshot = snapshot.clone();
  for test in &tests {
    let file = native_snapshot
      .files
      .get_mut(&test.namespace)
      .expect("test namespace should exist in temporary snapshot");
    let code = Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::Leaf(Arc::from(test.synthetic_definition.as_str())),
      Cirru::List(vec![]),
      test.code.clone(),
    ]);
    let mut entry = snapshot::CodeEntry::from_code(code);
    entry.schema = generated_zero_arg_fn_schema(calcit::calcit::DYNAMIC_TYPE.clone(), HashSet::new());
    file.defs.insert(test.synthetic_definition.clone(), entry);
  }

  // Diagnostics from loading belong to `--check-only`; set them aside so the
  // blocking ones a test's own compilation raises are told apart (0.37.0).
  let load_advisories = runner::preprocess::take_advisories();
  let mut native_compile_errors = HashMap::new();

  if let Some(affected_ids) = &affected_ids {
    install_snapshot_into_program(&native_snapshot)?;
    // `--affected` needs every candidate's static dependency graph.
    for test in &tests {
      let checkpoint = program::checkpoint_compiled_program();
      let warnings = RefCell::new(Vec::new());
      let compiled =
        runner::preprocess::ensure_ns_def_compiled(&test.namespace, &test.synthetic_definition, &warnings, &CallStackList::default());
      let blocking = take_blocking_test_advisories();
      if let Err(failure) = compiled {
        native_compile_errors.insert(test.id(), join_test_errors(failure.headline(), blocking));
      } else if let Some(error) = blocking {
        native_compile_errors.insert(test.id(), error);
      } else if !warnings.borrow().is_empty() {
        let warnings = warnings.borrow();
        native_compile_errors.insert(
          test.id(),
          format!(
            "Found {} errors, test blocked: {}",
            warnings.len(),
            warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
          ),
        );
      } else {
        checkpoint.commit();
      }
    }
    let compiled = program::clone_existing_compiled_program();
    let compiled_by_id = compiled
      .values()
      .flat_map(|file| file.defs.values())
      .map(|definition| (definition.def_id, definition))
      .collect::<HashMap<_, _>>();
    let before_affected = tests.len();
    tests.retain(|test| {
      native_compile_errors.contains_key(&test.id())
        || options
          .affected
          .iter()
          .any(|target| target == &format!("{}/{}", test.namespace, test.definition))
        || compiled_test_depends_on(&compiled, &compiled_by_id, test, affected_ids)
    });
    excluded.explicit_filter += before_affected.saturating_sub(tests.len());
  }

  if tests.is_empty() || options.list {
    for advisory in load_advisories.iter().cloned() {
      runner::preprocess::push_advisory(advisory);
    }
  }
  if tests.is_empty() {
    if structured_mode {
      let summaries = backends
        .iter()
        .map(|b| BackendTestSummary {
          backend: b.as_str(),
          selected: 0,
          executed: 0,
          passed: 0,
          failed: 0,
          skipped: 0,
          duration_ms: 0.0,
        })
        .collect();
      emit_test_report(
        output_format,
        &make_multi_backend_test_report(
          if options.list { "list" } else { "run" },
          options.backend.clone(),
          Some(&entry_scope_info),
          0,
          excluded.clone(),
          0.0,
          options.summary_only,
          summaries,
          vec![],
        ),
      );
    }
    if let Some(error) = no_tests_matched_error(options) {
      return Err(error);
    } else if !structured_mode {
      println!("No tests are affected.");
      if !excluded.is_empty() {
        println!("Excluded/skipped: {}", excluded.format_human());
      }
    }
    return Ok(());
  }

  if options.list {
    emit_list_result(
      output_format,
      structured_mode,
      options,
      &backends,
      &entry_scope_info,
      &excluded,
      &tests,
    );
    return Ok(());
  }

  if !structured_mode {
    if entry_scope_info.entry_scoped {
      if let Some(target) = entry_scope_info.entry_target {
        println!("Entry scope: {} (target :{target})", entry_scope_info.entry);
      } else {
        println!("Entry scope: {}", entry_scope_info.entry);
      }
    }
    if multi_backend {
      let names = backends.iter().map(|b| b.as_str()).collect::<Vec<_>>().join(", ");
      println!("Running {} test(s) across backends [{}]...", tests.len(), names);
    } else {
      println!("Running {} test(s)...", tests.len());
    }
  }

  let total_started = Instant::now();
  let mut backend_summaries = Vec::with_capacity(backends.len());
  let mut all_rows = Vec::new();
  let mut total_failures = 0usize;
  let mut stop_remaining_backends = false;

  for &backend in &backends {
    if stop_remaining_backends {
      backend_summaries.push(BackendTestSummary {
        backend: backend.as_str(),
        selected: tests.len(),
        executed: 0,
        passed: 0,
        failed: 0,
        skipped: 0,
        duration_ms: 0.0,
      });
      continue;
    }

    let backend_started = Instant::now();
    if !structured_mode && multi_backend {
      println!("\n[{}]", backend.as_str().cyan().bold());
    }

    let mut skipped_map: HashMap<String, String> = HashMap::new();
    let mut runnable = Vec::new();
    for test in &tests {
      if let Some(reason) = classify_backend_skip(test, backend, multi_backend, active_entry_target) {
        skipped_map.insert(test.id(), reason);
      } else {
        runnable.push(test.clone());
      }
    }

    let executed_outcomes: HashMap<String, BackendTestOutcome> = if runnable.is_empty() {
      HashMap::new()
    } else {
      match backend {
        TestBackend::Native => run_native_backend(
          &native_snapshot,
          &runnable,
          &mut native_compile_errors,
          options.fail_fast,
          structured_mode,
          options.summary_only,
          multi_backend,
        )?,
        TestBackend::Js => js_backend::run_js_backend(snapshot, &runnable, options.fail_fast)?,
        TestBackend::Wasm => wasm_backend::run_wasm_backend(snapshot, project_namespaces, &runnable, options.fail_fast)?,
      }
    };

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;

    for test in &tests {
      let id = test.id();
      if let Some(reason) = skipped_map.remove(&id) {
        skipped += 1;
        if !structured_mode && !options.summary_only {
          println!("  {} {id} ({reason})", "SKIP".yellow());
        }
        if !options.summary_only {
          all_rows.push(TestReportRow {
            id,
            backend: Some(backend.as_str()),
            status: "skipped",
            duration_ms: None,
            error: None,
            skip_reason: Some(reason),
          });
        }
      } else if let Some(outcome) = executed_outcomes.get(&id) {
        match outcome.status {
          "passed" => {
            passed += 1;
            if backend != TestBackend::Native && !structured_mode && !options.summary_only {
              println!("  {} {id}", "PASS".green());
            }
          }
          "failed" => {
            failed += 1;
            if backend != TestBackend::Native && !structured_mode {
              let err = outcome.error.as_deref().unwrap_or("unknown failure");
              println!("  {} {id}: {err}", "FAIL".red());
            }
          }
          "skipped" => {
            skipped += 1;
            if backend != TestBackend::Native && !structured_mode && !options.summary_only {
              let reason = outcome.skip_reason.as_deref().unwrap_or("skipped");
              println!("  {} {id} ({reason})", "SKIP".yellow());
            }
          }
          _ => {}
        }
        if !options.summary_only {
          all_rows.push(TestReportRow {
            id,
            backend: Some(backend.as_str()),
            status: outcome.status,
            duration_ms: outcome.duration_ms,
            error: outcome.error.clone(),
            skip_reason: outcome.skip_reason.clone(),
          });
        }
      }
    }

    let backend_duration_ms = backend_started.elapsed().as_secs_f64() * 1000.0;
    total_failures += failed;
    backend_summaries.push(BackendTestSummary {
      backend: backend.as_str(),
      selected: tests.len(),
      executed: passed + failed,
      passed,
      failed,
      skipped,
      duration_ms: backend_duration_ms,
    });

    if options.fail_fast && failed > 0 {
      stop_remaining_backends = true;
    }
  }

  for advisory in load_advisories {
    runner::preprocess::push_advisory(advisory);
  }

  let total_duration_ms = total_started.elapsed().as_secs_f64() * 1000.0;
  excluded.backend = backend_summaries.iter().map(|summary| summary.skipped).sum();
  let report = make_multi_backend_test_report(
    "run",
    options.backend.clone(),
    Some(&entry_scope_info),
    tests.len(),
    excluded,
    total_duration_ms,
    options.summary_only,
    backend_summaries,
    all_rows,
  );

  if structured_mode {
    emit_test_report(output_format, &report);
  } else {
    if multi_backend {
      println!();
      for summary in &report.backends {
        println!(
          "  [{}] {} passed; {} failed; {} skipped; {:.2}ms",
          summary.backend,
          summary.passed.to_string().green(),
          summary.failed.to_string().red(),
          summary.skipped.to_string().yellow(),
          summary.duration_ms
        );
      }
      println!(
        "Test result ({}): {} passed; {} failed; {} skipped; {:.2}ms",
        options.backend,
        report.passed.to_string().green(),
        report.failed.to_string().red(),
        report.skipped.to_string().yellow(),
        report.duration_ms
      );
    } else if report.skipped > 0 {
      println!(
        "Test result: {} passed; {} failed; {} skipped; {:.2}ms",
        report.passed.to_string().green(),
        report.failed.to_string().red(),
        report.skipped.to_string().yellow(),
        report.duration_ms
      );
    } else {
      println!(
        "Test result: {} passed; {} failed; {:.2}ms",
        report.passed.to_string().green(),
        report.failed.to_string().red(),
        report.duration_ms
      );
    }
    if !report.excluded.is_empty() {
      println!("Excluded/skipped: {}", report.excluded.format_human());
    }
  }

  if total_failures == 0 {
    Ok(())
  } else {
    Err(format!("{total_failures} test(s) failed"))
  }
}

fn emit_list_result(
  output_format: cli_handlers::StructuredOutputFormat,
  structured_mode: bool,
  options: &TestCommand,
  backends: &[TestBackend],
  entry_scope_info: &EntryScopeInfo,
  excluded: &ExcludedSummary,
  tests: &[RunnableTest],
) {
  if structured_mode {
    let summaries = backends
      .iter()
      .map(|b| BackendTestSummary {
        backend: b.as_str(),
        selected: tests.len(),
        executed: 0,
        passed: 0,
        failed: 0,
        skipped: 0,
        duration_ms: 0.0,
      })
      .collect();
    let rows = if options.summary_only {
      vec![]
    } else {
      tests
        .iter()
        .map(|test| TestReportRow {
          id: test.id(),
          backend: (backends.len() == 1).then(|| backends[0].as_str()),
          status: "selected",
          duration_ms: None,
          error: None,
          skip_reason: None,
        })
        .collect()
    };
    emit_test_report(
      output_format,
      &make_multi_backend_test_report(
        "list",
        options.backend.clone(),
        Some(entry_scope_info),
        tests.len(),
        excluded.clone(),
        0.0,
        options.summary_only,
        summaries,
        rows,
      ),
    );
  } else if !options.summary_only {
    for test in tests {
      println!("{}", test.id());
    }
    println!("{} test(s)", tests.len());
    if !excluded.is_empty() {
      println!("Excluded/skipped: {}", excluded.format_human());
    }
  }
}

pub(crate) fn install_snapshot_into_program(snapshot: &snapshot::Snapshot) -> Result<(), String> {
  {
    let mut program_data = program::PROGRAM_CODE_DATA.write().expect("open program data");
    *program_data = program::extract_program_data(snapshot)?;
  }
  program::register_program_source(snapshot);
  Ok(())
}

fn run_native_backend(
  native_snapshot: &snapshot::Snapshot,
  tests: &[RunnableTest],
  compile_errors: &mut HashMap<String, String>,
  fail_fast: bool,
  structured_mode: bool,
  summary_only: bool,
  _multi_backend: bool,
) -> Result<HashMap<String, BackendTestOutcome>, String> {
  let _backend_checkpoint = program::checkpoint_compiled_program();
  install_snapshot_into_program(native_snapshot)?;

  let mut outcomes = HashMap::with_capacity(tests.len());
  for test in tests {
    let id = test.id();
    let test_started = Instant::now();
    let result = if let Some(error) = compile_errors.remove(&id) {
      Err(error)
    } else if let Some(expected_trap) = &test.expect_trap {
      // Compile first so preprocessing/type errors still fail an `:expect-trap` test.
      let checkpoint = program::checkpoint_compiled_program();
      let warnings = RefCell::new(Vec::new());
      let compiled =
        runner::preprocess::ensure_ns_def_compiled(&test.namespace, &test.synthetic_definition, &warnings, &CallStackList::default());
      let blocking = take_blocking_test_advisories();
      let compile_result = if let Err(failure) = compiled {
        Err(join_test_errors(failure.headline(), blocking))
      } else if let Some(error) = blocking {
        Err(error)
      } else if !warnings.borrow().is_empty() {
        let warnings = warnings.borrow();
        LocatedWarning::print_list(&warnings);
        Err(format!("Found {} errors, runner blocked", warnings.len()))
      } else {
        Ok(())
      };
      let result = match compile_result {
        Err(compile_error) => Err(compile_error),
        Ok(()) => {
          let run = calcit::run_compiled_program(
            Arc::from(test.namespace.as_str()),
            Arc::from(test.synthetic_definition.as_str()),
            &[],
          );
          match run {
            Ok(_) => {
              let suffix = if expected_trap.is_empty() {
                String::new()
              } else {
                format!(" containing `{expected_trap}`")
              };
              Err(format!("expected runtime trap{suffix}, but test returned normally"))
            }
            Err(failure) => {
              if expected_trap.is_empty() || failure.msg.contains(expected_trap.as_str()) {
                Ok(())
              } else {
                Err(format!("expected runtime trap containing `{expected_trap}`, got: {}", failure.msg))
              }
            }
          }
        }
      };
      if result.is_ok() {
        checkpoint.commit();
      }
      result
    } else {
      // Keep runtime state intact; only roll back compiled entries if this test fails.
      let checkpoint = program::checkpoint_compiled_program();
      let run = calcit::run_program_with_docs(
        Arc::from(test.namespace.as_str()),
        Arc::from(test.synthetic_definition.as_str()),
        &[],
      )
      .map(|_| ())
      .map_err(|failure| {
        LocatedWarning::print_list(&failure.warnings);
        failure.msg
      });
      let result = match (run, take_blocking_test_advisories()) {
        (run, None) => run,
        (Ok(()), Some(error)) => Err(error),
        (Err(message), blocking) => Err(join_test_errors(message, blocking)),
      };
      if result.is_ok() {
        checkpoint.commit();
      }
      result
    };
    // Synthetic test roots are never reused after this iteration. Removing
    // them keeps later checkpoints from copying an ever-growing cache.
    program::remove_compiled_def(&test.namespace, &test.synthetic_definition);
    let elapsed_ms = test_started.elapsed().as_secs_f64() * 1000.0;
    match result {
      Ok(()) => {
        if !structured_mode && !summary_only {
          println!("  {} {id}", "PASS".green());
        }
        outcomes.insert(id, BackendTestOutcome::passed(elapsed_ms));
      }
      Err(error) => {
        if !structured_mode {
          println!("  {} {id}: {error}", "FAIL".red());
        }
        outcomes.insert(id, BackendTestOutcome::failed(elapsed_ms, error));
        if fail_fast {
          break;
        }
      }
    }
  }
  Ok(outcomes)
}

/// Blocking diagnostics (such as `E_UNBOUND_TYPE_SLOT`) raised while a test
/// compiled fail that test; the other advisories stay queued.
/// A test fails on an open type slot (#2627). Bare broad types and Options
/// erased to nil stay advisories here, so tests can still replay them.
pub(crate) fn take_blocking_test_advisories() -> Option<String> {
  let (blocking, advisories): (Vec<_>, Vec<_>) = runner::preprocess::take_advisories()
    .into_iter()
    .partition(|advisory| advisory.code() == Some(snapshot::UNBOUND_TYPE_SLOT_ERROR));
  for advisory in advisories {
    runner::preprocess::push_advisory(advisory);
  }
  if blocking.is_empty() {
    return None;
  }
  LocatedWarning::print_list(&blocking);
  Some(blocking.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))
}

pub(crate) fn join_test_errors(message: String, blocking: Option<String>) -> String {
  match blocking {
    Some(blocking) => format!("{message}; {blocking}"),
    None => message,
  }
}

fn no_tests_matched_error(options: &TestCommand) -> Option<String> {
  options
    .name
    .as_ref()
    .map(|name| format!("Test named `{name}` was not found in the selected scope"))
    .or_else(|| options.require_match.then(|| "No tests matched the requested selection".to_owned()))
}

fn parse_test_scope(target: &str) -> Result<(String, Option<String>), String> {
  if target.contains('/') {
    let (namespace, definition) = util::string::extract_ns_def(target)?;
    Ok((namespace, Some(definition)))
  } else if target.trim().is_empty() {
    Err("Test scope must be a namespace or namespace/definition".to_owned())
  } else {
    Ok((target.to_owned(), None))
  }
}

fn resolve_affected_definition_ids(targets: &[String], snapshot: &snapshot::Snapshot) -> Result<HashSet<program::DefId>, String> {
  let mut ids = HashSet::with_capacity(targets.len());
  for target in targets {
    let (namespace, definition) = util::string::extract_ns_def(target)?;
    if !snapshot
      .files
      .get(&namespace)
      .is_some_and(|file| file.defs.contains_key(&definition))
    {
      return Err(format!("Affected definition `{target}` not found"));
    }
    ids.insert(program::ensure_def_id(&namespace, &definition));
  }
  Ok(ids)
}

fn compiled_test_depends_on(
  compiled: &program::CompiledProgram,
  compiled_by_id: &HashMap<program::DefId, &program::CompiledDef>,
  test: &RunnableTest,
  affected_ids: &HashSet<program::DefId>,
) -> bool {
  let Some(root) = compiled
    .get(test.namespace.as_str())
    .and_then(|file| file.get(&test.synthetic_definition))
  else {
    return true;
  };
  let mut pending = root.deps.clone();
  let mut visited = HashSet::new();
  while let Some(def_id) = pending.pop() {
    if affected_ids.contains(&def_id) {
      return true;
    }
    if visited.insert(def_id)
      && let Some(definition) = compiled_by_id.get(&def_id)
    {
      pending.extend(definition.deps.iter().copied());
    }
  }
  false
}

/// Small RAII guard that removes a temporary directory when dropped.
pub(crate) struct TempDirGuard(pub(crate) std::path::PathBuf);

impl TempDirGuard {
  pub(crate) fn new(prefix: &str) -> Result<Self, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|err| format!("Failed to create temporary test directory {}: {err}", dir.display()))?;
    Ok(Self(dir))
  }
}

impl Drop for TempDirGuard {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}
