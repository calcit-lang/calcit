use super::*;
#[allow(unused_imports)]
pub(super) use calcit::calcit::{
  Calcit, CalcitFnTypeAnnotation, CalcitProc, CalcitTypeAnnotation, MacroExpansionType, MacroSignature, MacroSyntaxType, SchemaKind,
};
#[allow(unused_imports)]
pub(super) use std::cell::RefCell;
#[allow(unused_imports)]
pub(super) use std::collections::HashSet;
#[allow(unused_imports)]
pub(super) use std::fs;
#[allow(unused_imports)]
pub(super) use std::sync::Arc;

#[path = "type_fail/callbacks_and_schemas.rs"]
mod callbacks_and_schemas;
#[path = "type_fail/effects_and_defimpl.rs"]
mod effects_and_defimpl;
#[path = "type_fail/options_and_collections.rs"]
mod options_and_collections;
#[path = "type_fail/slots_and_nil_contracts.rs"]
mod slots_and_nil_contracts;
#[path = "type_fail/strict_boundaries.rs"]
mod strict_boundaries;
#[path = "type_fail/unions_and_dyn_traits.rs"]
mod unions_and_dyn_traits;

fn lock_fixture_tests() -> std::sync::MutexGuard<'static, ()> {
  super::GLOBAL_TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

struct StrictTypesReset {
  previous: bool,
}

impl StrictTypesReset {
  fn enabled() -> Self {
    let previous = runner::preprocess::is_strict_types_enabled();
    runner::preprocess::set_strict_types(true);
    Self { previous }
  }

  fn disabled() -> Self {
    let previous = runner::preprocess::is_strict_types_enabled();
    runner::preprocess::set_strict_types(false);
    Self { previous }
  }
}

impl Drop for StrictTypesReset {
  fn drop(&mut self) {
    runner::preprocess::set_strict_types(self.previous);
  }
}

/// Run a test body in a dedicated thread with a 32 MiB stack.
/// The suite lock is acquired inside the spawned thread so it is held for the
/// duration of the run and dropped before the thread exits.
fn run_with_large_stack(f: impl FnOnce() + Send + 'static) {
  const STACK_SIZE: usize = 32 * 1024 * 1024;
  std::thread::Builder::new()
    .stack_size(STACK_SIZE)
    .spawn(move || {
      let _guard = lock_fixture_tests();
      let _ = runner::preprocess::take_advisories();
      f();
    })
    .expect("spawn test thread")
    .join()
    .expect("test thread panicked");
}

fn load_fixture_entries_with_entry(path: &str, selected_entry: Option<&str>) -> ProgramEntries {
  builtins::effects::init_effects_states();

  let content = fs::read_to_string(path).unwrap_or_else(|_| panic!("Failed to read fixture: {path}"));
  let data = cirru_edn::parse(&content).unwrap_or_else(|e| panic!("Failed to parse fixture {path}: {e}"));
  let mut snapshot = snapshot::load_snapshot_data(&data, path).unwrap_or_else(|e| panic!("Failed to load fixture {path}: {e}"));
  snapshot
    .select_entry(selected_entry)
    .unwrap_or_else(|e| panic!("Failed to select fixture entry for {path}: {e}"));

  prepare_snapshot_entries(snapshot)
}

fn load_snippet_entries(snippet: &str) -> ProgramEntries {
  load_snippet_entries_with_main_schema(snippet, None)
}

fn load_snippet_entries_with_main_schema(snippet: &str, main_schema: Option<Arc<CalcitTypeAnnotation>>) -> ProgramEntries {
  builtins::effects::init_effects_states();

  let mut snapshot = snapshot::Snapshot::default();
  let mut file = snapshot::create_file_from_snippet(snippet).expect("test snippet should parse");
  annotate_snippet_macros(&mut file);
  if let Some(schema) = main_schema
    && let Some(entry) = file.defs.get_mut("main!")
  {
    entry.schema = schema;
  }
  snapshot.files.insert("app.main".to_owned(), file);

  prepare_snapshot_entries(snapshot)
}

/// Give every `defmacro` in a snippet file a Macro schema with one Syntax input
/// per parameter, as a checked library would declare.
fn annotate_snippet_macros(file: &mut snapshot::FileInSnapShot) {
  for entry in file.defs.values_mut() {
    let Some(required_inputs) = (match &entry.code {
      cirru_parser::Cirru::List(items) if matches!(items.first(), Some(cirru_parser::Cirru::Leaf(head)) if head.as_ref() == "defmacro") => {
        match items.get(2) {
          Some(cirru_parser::Cirru::List(params)) => Some(vec![MacroSyntaxType::Syntax; params.len()]),
          _ => None,
        }
      }
      _ => None,
    }) else {
      continue;
    };
    entry.schema = Arc::new(CalcitTypeAnnotation::Macro(Arc::new(MacroSignature {
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      required_inputs: Arc::new(required_inputs),
      optional_inputs: Arc::new(vec![]),
      rest_input: None,
      expansion: MacroExpansionType::Dynamic,
      capabilities: Arc::new(HashSet::new()),
      features: Arc::new(HashSet::new()),
    })));
  }
}

/// Load `app.main` from `snippet` with `library_snippet` as the dependency
/// namespace `library_ns`, which is not a project namespace.
fn load_snippet_entries_with_library(library_ns: &str, library_snippet: &str, snippet: &str) -> ProgramEntries {
  builtins::effects::init_effects_states();

  let mut snapshot = snapshot::Snapshot::default();
  let mut file = snapshot::create_file_from_snippet(snippet).expect("test snippet should parse");
  annotate_snippet_macros(&mut file);
  snapshot.files.insert("app.main".to_owned(), file);

  let mut library = snapshot::create_file_from_snippet(library_snippet).expect("library snippet should parse");
  annotate_snippet_macros(&mut library);
  library.ns.code = vec!["ns", library_ns].into();
  prepare_snapshot_entries_with_libraries(snapshot, vec![(library_ns.to_owned(), library)])
}

fn prepare_snapshot_entries(snapshot: snapshot::Snapshot) -> ProgramEntries {
  prepare_snapshot_entries_with_libraries(snapshot, vec![])
}

fn prepare_snapshot_entries_with_libraries(
  mut snapshot: snapshot::Snapshot,
  libraries: Vec<(String, snapshot::FileInSnapShot)>,
) -> ProgramEntries {
  injection::inject_platform_apis();
  let project_namespaces: HashSet<String> = snapshot.files.keys().cloned().collect();
  snapshot.files.extend(libraries);

  for (k, v) in &cached_core_snapshot().files {
    snapshot.files.insert(k.to_owned(), v.to_owned());
  }
  runner::preprocess::set_project_namespaces(&project_namespaces);

  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().expect("open program data");
    *prgm = program::extract_program_data(&snapshot).expect("extract program data");
  }

  let selected_entry = snapshot.active_entry().expect("selected fixture entry");
  let config_init = selected_entry.init_fn.to_string();
  let config_reload = selected_entry.reload_fn.to_string();
  let (init_ns, init_def) = util::string::extract_ns_def(&config_init).expect("extract init ns/def");
  let (reload_ns, reload_def) = util::string::extract_ns_def(&config_reload).expect("extract reload ns/def");

  program::clear_runtime_caches_for_reload(init_ns.clone().into(), reload_ns.clone().into(), true).expect("clear runtime caches");

  let warmup_warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
  runner::preprocess::ensure_ns_def_compiled(
    calcit::calcit::CORE_NS,
    calcit::calcit::BUILTIN_IMPLS_ENTRY,
    &warmup_warnings,
    &CallStackList::default(),
  )
  .expect("preprocess builtin impls");

  ProgramEntries {
    init_fn: Arc::from(config_init),
    reload_fn: Arc::from(config_reload),
    init_def: init_def.into(),
    init_ns: init_ns.into(),
    reload_ns: reload_ns.into(),
    reload_def: reload_def.into(),
  }
}

fn load_fixture_entries(path: &str) -> ProgramEntries {
  load_fixture_entries_with_entry(path, None)
}

fn assert_strict_snippet(snippet: &str, passes: bool, label: &str) {
  let mut entries = load_snippet_entries(snippet);
  entries.reload_fn = entries.init_fn.clone();
  entries.reload_ns = entries.init_ns.clone();
  entries.reload_def = entries.init_def.clone();
  let _strict = StrictTypesReset::enabled();
  let result = run_check_only(&entries);
  assert_eq!(result.is_ok(), passes, "{label}: {result:?}");
}

fn simple_fn_schema(arg_types: Vec<Arc<CalcitTypeAnnotation>>, return_type: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  })))
}

fn parse_schema_str(schema: &str) -> Arc<CalcitTypeAnnotation> {
  let node = cirru_parser::parse(schema)
    .unwrap_or_else(|e| panic!("failed to parse schema `{schema}`: {e}"))
    .remove(0);
  snapshot::parse_schema_annotation_for_write(&node).unwrap_or_else(|e| panic!("failed to parse schema annotation `{schema}`: {e}"))
}

fn load_multi_file_entries(files: &[(&str, &str)]) -> ProgramEntries {
  builtins::effects::init_effects_states();
  let mut snapshot = snapshot::Snapshot::default();
  for (ns, snippet) in files {
    let mut file = snapshot::create_file_from_snippet(snippet).unwrap_or_else(|e| panic!("failed to parse snippet for {ns}: {e}"));
    annotate_snippet_macros(&mut file);
    snapshot.files.insert((*ns).to_owned(), file);
  }
  prepare_snapshot_entries(snapshot)
}

fn preprocess_def(ns: &str, def: &str) -> (Result<(), calcit::calcit::CalcitErr>, Vec<LocatedWarning>) {
  let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(vec![]);
  let result = runner::preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default());
  (result, warnings.into_inner())
}

fn preprocess_entries(entries: &ProgramEntries) -> (Result<(), calcit::calcit::CalcitErr>, Vec<LocatedWarning>) {
  preprocess_def(&entries.init_ns, &entries.init_def)
}

fn preprocess_snippet(snippet: &str) -> (Result<(), calcit::calcit::CalcitErr>, Vec<LocatedWarning>) {
  let entries = load_snippet_entries(snippet);
  preprocess_entries(&entries)
}

fn assert_strict_fixture_error(fixture: &str, expected: &[&str]) {
  let _strict = StrictTypesReset::enabled();
  let entries = load_fixture_entries(fixture);
  assert_check_err_contains(&entries, fixture, expected);
}

fn assert_check_err_contains(entries: &ProgramEntries, label: &str, expected: &[&str]) -> String {
  let err = run_check_only(entries).expect_err(label);
  for needle in expected {
    assert!(err.contains(needle), "{label}: expected `{needle}` in: {err}");
  }
  err
}

fn assert_warning_count(warnings: &[LocatedWarning], code: &str, needles: &[&str], expected_count: usize, label: &str) {
  let count = warnings
    .iter()
    .filter(|w| w.code() == Some(code) && needles.iter().all(|needle| w.message().contains(needle)))
    .count();
  assert_eq!(
    count, expected_count,
    "{label}: expected {expected_count} warning(s) matching ({code}, {needles:?}), got: {warnings:?}"
  );
}

fn assert_has_warning(warnings: &[LocatedWarning], code: &str, needles: &[&str], label: &str) {
  assert!(
    warnings
      .iter()
      .any(|w| w.code() == Some(code) && needles.iter().all(|needle| w.message().contains(needle))),
    "{label}: expected warning matching ({code}, {needles:?}), got: {warnings:?}"
  );
}

struct ProofAuditReset {
  previous: bool,
}

impl ProofAuditReset {
  fn disabled() -> Self {
    let previous = runner::preprocess::default_proof_enabled();
    runner::preprocess::set_default_proof_audit(false);
    Self { previous }
  }
}

impl Drop for ProofAuditReset {
  fn drop(&mut self) {
    runner::preprocess::set_default_proof_audit(self.previous);
  }
}
