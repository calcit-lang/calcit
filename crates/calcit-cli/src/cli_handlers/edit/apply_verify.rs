//! In-memory verification and affected-test execution for `calcit edit apply --verify`.
//!
//! Runs preprocess/type checking (and optional affected definition `:tests`) directly
//! against the mutated in-memory `Snapshot` before `calcit.cirru` is persisted to disk.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use calcit_core::calcit::{CalcitFnTypeAnnotation, CalcitTypeAnnotation, DYNAMIC_TYPE, LocatedWarning, SchemaKind};
use calcit_core::call_stack::CallStackList;
use calcit_core::snapshot::{self, CodeEntry, Snapshot};
use calcit_core::{ProgramEntries, program, runner, util};
use cirru_edn::EdnTag;
use cirru_parser::Cirru;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ApplyVerifyOptions {
  pub(crate) verify: bool,
  pub(crate) verify_tests: bool,
}

impl ApplyVerifyOptions {
  pub(crate) fn enabled(self) -> bool {
    self.verify || self.verify_tests
  }

  pub(crate) fn mode_label(self) -> &'static str {
    if self.verify_tests { "check+tests" } else { "check" }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ApplyVerifyDiagnostic {
  pub(crate) code: String,
  pub(crate) phase: String,
  pub(crate) severity: String,
  pub(crate) message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) location: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) test: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ApplyVerifyTestsSummary {
  pub(crate) selected: usize,
  pub(crate) executed: usize,
  pub(crate) passed: usize,
  pub(crate) failed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ApplyVerificationReport {
  pub(crate) status: &'static str,
  pub(crate) mode: &'static str,
  pub(crate) checked_targets: Vec<String>,
  pub(crate) error_count: usize,
  pub(crate) warning_count: usize,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) tests: Option<ApplyVerifyTestsSummary>,
  pub(crate) diagnostics: Vec<ApplyVerifyDiagnostic>,
}

impl ApplyVerificationReport {
  pub(crate) fn passed(&self) -> bool {
    self.status == "passed"
  }
}

pub(crate) fn format_human_verification_lines(verification: &ApplyVerificationReport) -> String {
  use colored::Colorize as _;
  use std::fmt::Write as _;

  let mut out = String::new();
  let _ = writeln!(
    &mut out,
    "- verification ({}): **{}** ({} error(s), {} warning(s))",
    verification.mode,
    verification.status.to_uppercase(),
    verification.error_count,
    verification.warning_count
  );
  if let Some(tests) = &verification.tests {
    let _ = writeln!(
      &mut out,
      "- tests: `{}` selected, `{}` executed, `{}` passed, `{}` failed",
      tests.selected, tests.executed, tests.passed, tests.failed
    );
  }
  for diag in &verification.diagnostics {
    let loc = diag
      .test
      .as_deref()
      .or(diag.location.as_deref())
      .map(|s| format!(" ({s})"))
      .unwrap_or_default();
    let _ = writeln!(&mut out, "  {} [{}]{loc}: {}", "✗".red(), diag.code, diag.message);
  }
  out
}

pub(crate) fn format_verification_rollback_error(snapshot_file: &str, verification: &ApplyVerificationReport) -> String {
  format!(
    "[E_APPLY_VERIFY_FAILED] Verification failed ({} error(s), {} warning(s)); changes were rolled back and '{snapshot_file}' was not modified.\n{}",
    verification.error_count,
    verification.warning_count,
    format_human_verification_lines(verification).trim_end()
  )
}

#[derive(Debug, Clone)]
struct RunnableTest {
  namespace: String,
  definition: String,
  name: String,
  synthetic_definition: String,
  code: Cirru,
  expect_trap: Option<String>,
}

impl RunnableTest {
  fn id(&self) -> String {
    format!("{}/{}#{}", self.namespace, self.definition, self.name)
  }
}

fn program_entries(snapshot: &Snapshot) -> Result<ProgramEntries, String> {
  let entry = snapshot.active_entry()?;
  let (init_ns, init_def) = util::string::extract_ns_def(&entry.init_fn)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(&entry.reload_fn)?;
  Ok(ProgramEntries {
    init_fn: Arc::from(entry.init_fn.as_str()),
    reload_fn: Arc::from(entry.reload_fn.as_str()),
    init_ns: Arc::from(init_ns),
    init_def: Arc::from(init_def),
    reload_ns: Arc::from(reload_ns),
    reload_def: Arc::from(reload_def),
  })
}

pub(super) fn prepare_snapshot_for_verify(staged: &Snapshot, snapshot_file: &str) -> Result<Snapshot, String> {
  let input_path = Path::new(snapshot_file);
  let base_dir = input_path.parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let core_snapshot = calcit_core::core_snapshot()?;

  let mut selected = staged.clone();
  let module_paths = calcit_core::resolve_effective_module_paths(&selected.active_entry()?.modules, base_dir, &module_folder, false)?;
  for module_path in module_paths {
    let loaded = calcit_core::load_module(&module_path, base_dir, &module_folder)?;
    calcit_core::merge_project_module_files(&mut selected, &loaded, &module_path)?;
  }
  crate::apply_strict_feature_policy_defaults(&mut selected)?;
  crate::attach_missing_core_namespaces(&mut selected, core_snapshot.clone());
  Ok(selected)
}

fn warning_to_diagnostic(warning: &LocatedWarning) -> ApplyVerifyDiagnostic {
  let is_error = warning
    .code()
    .map_or_else(|| warning.message().starts_with("[Error]"), |code| code.starts_with("E_"));
  let fallback_code = if is_error { "E_PREPROCESS" } else { "W_PREPROCESS" };
  let location = warning
    .as_json()
    .get("location")
    .and_then(|v| v.as_str())
    .filter(|s| !s.is_empty())
    .map(str::to_owned);
  ApplyVerifyDiagnostic {
    code: warning.code().unwrap_or(fallback_code).to_owned(),
    phase: "preprocess".to_owned(),
    severity: if is_error { "error" } else { "warning" }.to_owned(),
    message: warning.message().to_owned(),
    location,
    test: None,
  }
}

type DiagnosticKey = (String, String, String, Option<String>, Option<String>);

fn push_unique_diagnostic(
  diagnostics: &mut Vec<ApplyVerifyDiagnostic>,
  seen: &mut HashSet<DiagnosticKey>,
  diag: ApplyVerifyDiagnostic,
) {
  let key = (
    diag.code.clone(),
    diag.phase.clone(),
    diag.message.clone(),
    diag.location.clone(),
    diag.test.clone(),
  );
  if seen.insert(key) {
    diagnostics.push(diag);
  }
}

fn generated_zero_arg_fn_schema() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: DYNAMIC_TYPE.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::<EdnTag>::new()),
  })))
}

fn take_blocking_test_advisories() -> Option<String> {
  let (blocking, advisories): (Vec<_>, Vec<_>) = runner::preprocess::take_advisories()
    .into_iter()
    .partition(|advisory| advisory.code() == Some(snapshot::UNBOUND_TYPE_SLOT_ERROR));
  for advisory in advisories {
    runner::preprocess::push_advisory(advisory);
  }
  if blocking.is_empty() {
    return None;
  }
  Some(blocking.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))
}

fn join_test_errors(message: String, blocking: Option<String>) -> String {
  match blocking {
    Some(blocking) => format!("{message}; {blocking}"),
    None => message,
  }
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

fn run_affected_tests(
  selected_snapshot: &Snapshot,
  project_namespaces: &HashSet<String>,
  touched_defs: &[(String, String)],
  diagnostics: &mut Vec<ApplyVerifyDiagnostic>,
  seen: &mut HashSet<DiagnosticKey>,
) -> Result<ApplyVerifyTestsSummary, String> {
  if touched_defs.is_empty() {
    return Ok(ApplyVerifyTestsSummary {
      selected: 0,
      executed: 0,
      passed: 0,
      failed: 0,
    });
  }

  let mut tests = Vec::new();
  let mut namespaces = selected_snapshot.files.keys().collect::<Vec<_>>();
  namespaces.sort();
  for namespace in namespaces {
    if !project_namespaces.contains(namespace) {
      continue;
    }
    let file = selected_snapshot.files.get(namespace).expect("namespace key should exist");
    let mut definitions = file.defs.keys().collect::<Vec<_>>();
    definitions.sort();
    for definition in definitions {
      let entry = file.defs.get(definition).expect("definition key should exist");
      for test in &entry.tests {
        tests.push(RunnableTest {
          namespace: namespace.clone(),
          definition: definition.clone(),
          name: test.name.clone(),
          synthetic_definition: String::new(),
          code: test.code.clone(),
          expect_trap: test.expect_trap.clone(),
        });
      }
    }
  }

  if tests.is_empty() {
    return Ok(ApplyVerifyTestsSummary {
      selected: 0,
      executed: 0,
      passed: 0,
      failed: 0,
    });
  }

  tests.sort_by_key(RunnableTest::id);

  let mut temp_snapshot = selected_snapshot.clone();
  for (index, test) in tests.iter_mut().enumerate() {
    let file = temp_snapshot
      .files
      .get_mut(&test.namespace)
      .expect("test namespace should exist in temporary snapshot");
    let mut synthetic = format!("&calcit:apply-verify-test:{index}");
    while file.defs.contains_key(&synthetic) {
      synthetic.push('_');
    }
    let code = Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::Leaf(Arc::from(synthetic.as_str())),
      Cirru::List(vec![]),
      test.code.clone(),
    ]);
    let mut entry = CodeEntry::from_code(code);
    entry.schema = generated_zero_arg_fn_schema();
    file.defs.insert(synthetic.clone(), entry);
    test.synthetic_definition = synthetic;
  }

  {
    let mut program_data = program::PROGRAM_CODE_DATA
      .write()
      .map_err(|_| "Failed to lock program code data for test verification".to_owned())?;
    *program_data = program::extract_program_data(&temp_snapshot)?;
  }
  program::register_program_source(&temp_snapshot);

  let touched_set: HashSet<(&str, &str)> = touched_defs.iter().map(|(ns, def)| (ns.as_str(), def.as_str())).collect();
  let affected_ids: HashSet<program::DefId> = touched_defs.iter().map(|(ns, def)| program::ensure_def_id(ns, def)).collect();

  let load_advisories = runner::preprocess::take_advisories();
  let mut compile_errors = HashMap::new();
  for test in &tests {
    let checkpoint = program::checkpoint_compiled_program();
    let warnings = RefCell::new(Vec::new());
    let compiled =
      runner::preprocess::ensure_ns_def_compiled(&test.namespace, &test.synthetic_definition, &warnings, &CallStackList::default());
    let blocking = take_blocking_test_advisories();
    if let Err(failure) = compiled {
      compile_errors.insert(test.id(), join_test_errors(failure.headline(), blocking));
    } else if let Some(error) = blocking {
      compile_errors.insert(test.id(), error);
    } else if !warnings.borrow().is_empty() {
      let warnings = warnings.borrow();
      compile_errors.insert(
        test.id(),
        format!(
          "Found {} error(s), test blocked: {}",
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
  tests.retain(|test| {
    let is_touched = touched_set.contains(&(test.namespace.as_str(), test.definition.as_str()));
    (is_touched && compile_errors.contains_key(&test.id()))
      || is_touched
      || compiled_test_depends_on(&compiled, &compiled_by_id, test, &affected_ids)
  });

  if tests.is_empty() {
    for advisory in load_advisories {
      runner::preprocess::push_advisory(advisory);
    }
    return Ok(ApplyVerifyTestsSummary {
      selected: 0,
      executed: 0,
      passed: 0,
      failed: 0,
    });
  }

  let mut passed = 0usize;
  let mut failed = 0usize;
  for test in &tests {
    let id = test.id();
    let result = if let Some(error) = compile_errors.remove(&id) {
      Err(error)
    } else if let Some(expected_trap) = &test.expect_trap {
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
        Err(format!(
          "Found {} error(s), runner blocked: {}",
          warnings.len(),
          warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
        ))
      } else {
        Ok(())
      };
      let res = match compile_result {
        Err(err) => Err(err),
        Ok(()) => {
          let run = calcit_core::run_compiled_program(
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
      if res.is_ok() {
        checkpoint.commit();
      }
      res
    } else {
      let checkpoint = program::checkpoint_compiled_program();
      let run = calcit_core::run_program_with_docs(
        Arc::from(test.namespace.as_str()),
        Arc::from(test.synthetic_definition.as_str()),
        &[],
      )
      .map(|_| ())
      .map_err(|failure| failure.msg);
      let res = match (run, take_blocking_test_advisories()) {
        (run, None) => run,
        (Ok(()), Some(error)) => Err(error),
        (Err(message), blocking) => Err(join_test_errors(message, blocking)),
      };
      if res.is_ok() {
        checkpoint.commit();
      }
      res
    };

    program::remove_compiled_def(&test.namespace, &test.synthetic_definition);
    match result {
      Ok(()) => passed += 1,
      Err(error) => {
        failed += 1;
        push_unique_diagnostic(
          diagnostics,
          seen,
          ApplyVerifyDiagnostic {
            code: "E_APPLY_VERIFY_TEST_FAILED".to_owned(),
            phase: "test".to_owned(),
            severity: "error".to_owned(),
            message: error,
            location: Some(format!("{}/{}", test.namespace, test.definition)),
            test: Some(id),
          },
        );
      }
    }
  }

  for advisory in load_advisories {
    runner::preprocess::push_advisory(advisory);
  }

  Ok(ApplyVerifyTestsSummary {
    selected: tests.len(),
    executed: passed + failed,
    passed,
    failed,
  })
}

/// Verify the mutated in-memory `Snapshot` before writing it to disk.
pub(crate) fn verify_staged_snapshot(
  staged: &Snapshot,
  snapshot_file: &str,
  touched_units: &[String],
  options: ApplyVerifyOptions,
) -> Result<ApplyVerificationReport, String> {
  let project_namespaces: HashSet<String> = staged.files.keys().cloned().collect();
  let selected = prepare_snapshot_for_verify(staged, snapshot_file)?;
  let entries = program_entries(&selected)?;

  let _strict_guard = crate::StrictTypesGuard::new(true);

  program::clear_runtime_caches_for_reload(entries.init_ns.clone(), entries.reload_ns.clone(), true)?;
  runner::preprocess::set_project_namespaces(&project_namespaces);
  let _ = runner::preprocess::take_advisories();
  {
    let mut data = program::PROGRAM_CODE_DATA
      .write()
      .map_err(|_| "Failed to lock program code data for verification".to_owned())?;
    *data = program::extract_program_data(&selected)?;
  }
  program::register_program_source(&selected);

  let builtin_warnings = RefCell::new(Vec::new());
  runner::preprocess::ensure_ns_def_compiled(
    calcit_core::calcit::CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    &builtin_warnings,
    &CallStackList::default(),
  )
  .map_err(|err| format!("Failed to compile core builtin impls during verification: {}", err.msg))?;

  let touched_defs: Vec<(String, String)> = touched_units
    .iter()
    .filter_map(|unit| unit.strip_prefix("def:"))
    .filter_map(|target| target.split_once('/').map(|(ns, def)| (ns.to_owned(), def.to_owned())))
    .filter(|(ns, def)| staged.files.get(ns).is_some_and(|file| file.defs.contains_key(def)))
    .collect();

  let mut target_pairs: Vec<(String, String)> = Vec::new();
  let mut target_seen: BTreeSet<(String, String)> = BTreeSet::new();
  let mut add_target = |ns: &str, def: &str| {
    if selected.files.get(ns).is_some_and(|file| file.defs.contains_key(def)) {
      let pair = (ns.to_owned(), def.to_owned());
      if target_seen.insert(pair.clone()) {
        target_pairs.push(pair);
      }
    }
  };
  add_target(&entries.init_ns, &entries.init_def);
  add_target(&entries.reload_ns, &entries.reload_def);
  for (ns, def) in &touched_defs {
    add_target(ns, def);
  }

  let checked_targets: Vec<String> = target_pairs.iter().map(|(ns, def)| format!("{ns}/{def}")).collect();

  let mut diagnostics = Vec::new();
  let mut seen_diags = HashSet::new();

  for (ns, def) in &target_pairs {
    let checkpoint = program::checkpoint_compiled_program();
    let warnings = RefCell::new(Vec::new());
    match runner::preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default()) {
      Ok(()) => {
        let collected = warnings.into_inner();
        if collected.is_empty() {
          checkpoint.commit();
        } else {
          for warning in &collected {
            push_unique_diagnostic(&mut diagnostics, &mut seen_diags, warning_to_diagnostic(warning));
          }
        }
      }
      Err(err) => {
        for warning in err.warnings.iter() {
          push_unique_diagnostic(&mut diagnostics, &mut seen_diags, warning_to_diagnostic(warning));
        }
        push_unique_diagnostic(
          &mut diagnostics,
          &mut seen_diags,
          ApplyVerifyDiagnostic {
            code: err.code.unwrap_or_else(|| "E_PREPROCESS".to_owned()),
            phase: "preprocess".to_owned(),
            severity: "error".to_owned(),
            message: err.msg,
            location: err.location.map(|loc| loc.to_string()),
            test: None,
          },
        );
      }
    }
  }

  let (blocking_advisories, _non_blocking_advisories) =
    runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  for warning in &blocking_advisories {
    let mut diag = warning_to_diagnostic(warning);
    "error".clone_into(&mut diag.severity);
    push_unique_diagnostic(&mut diagnostics, &mut seen_diags, diag);
  }

  let preprocess_passed = diagnostics.is_empty();
  let tests = if preprocess_passed && options.verify_tests {
    Some(run_affected_tests(
      &selected,
      &project_namespaces,
      &touched_defs,
      &mut diagnostics,
      &mut seen_diags,
    )?)
  } else {
    None
  };

  let error_count = diagnostics.iter().filter(|d| d.severity == "error").count();
  let warning_count = diagnostics.iter().filter(|d| d.severity == "warning").count();
  let passed = error_count == 0 && warning_count == 0 && tests.as_ref().is_none_or(|summary| summary.failed == 0);

  Ok(ApplyVerificationReport {
    status: if passed { "passed" } else { "failed" },
    mode: options.mode_label(),
    checked_targets,
    error_count,
    warning_count,
    tests,
    diagnostics,
  })
}
