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

#[derive(Debug, Clone)]
pub(crate) struct RunnableTest {
  pub(crate) namespace: String,
  pub(crate) definition: String,
  pub(crate) name: String,
  pub(crate) synthetic_definition: String,
  pub(crate) code: Cirru,
  pub(crate) expect_trap: Option<String>,
}

impl RunnableTest {
  fn id(&self) -> String {
    format!("{}/{}#{}", self.namespace, self.definition, self.name)
  }
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct TestReportRow {
  pub(crate) id: String,
  pub(crate) status: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) duration_ms: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) error: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct TestReport {
  pub(crate) schema_version: u32,
  pub(crate) command: &'static str,
  pub(crate) mode: &'static str,
  pub(crate) detail: &'static str,
  pub(crate) selected: usize,
  pub(crate) executed: usize,
  pub(crate) passed: usize,
  pub(crate) failed: usize,
  pub(crate) duration_ms: f64,
  pub(crate) tests: Vec<TestReportRow>,
}

fn emit_test_report(format: cli_handlers::StructuredOutputFormat, report: &TestReport) {
  let json = serde_json::to_string(report).expect("test report should serialize");
  if let Err(error) = format.print_json_text(&json) {
    eprintln!("{error}");
  }
}

pub(crate) fn make_test_report(
  mode: &'static str,
  tests: &[RunnableTest],
  passed: usize,
  failed: usize,
  duration_ms: f64,
  summary_only: bool,
  rows: Vec<TestReportRow>,
) -> TestReport {
  TestReport {
    schema_version: 1,
    command: "test",
    mode,
    detail: if summary_only { "summary" } else { "full" },
    selected: tests.len(),
    executed: passed + failed,
    passed,
    failed,
    duration_ms,
    tests: rows,
  }
}

pub(crate) fn run_tests(
  options: &TestCommand,
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
) -> Result<(), String> {
  let output_format = cli_handlers::StructuredOutputFormat::parse(&options.format, "test")?;
  let json_mode = output_format != cli_handlers::StructuredOutputFormat::Human;
  let _output_guard = ProgramOutputGuard::new(json_mode, options.summary_only);
  let scope = options.target.as_deref().map(parse_test_scope).transpose()?;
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
  let required_tags = options.tag.iter().map(|tag| tag.trim_start_matches(':')).collect::<HashSet<_>>();
  let excluded_tags = options
    .exclude_tag
    .iter()
    .map(|tag| tag.trim_start_matches(':'))
    .collect::<HashSet<_>>();
  let mut tests = Vec::new();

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
          continue;
        }
        if !required_tags.iter().all(|tag| test.tags.iter().any(|item| item.ref_str() == *tag)) {
          continue;
        }
        if excluded_tags.iter().any(|tag| test.tags.iter().any(|item| item.ref_str() == *tag)) {
          continue;
        }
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

  tests.sort_by_key(RunnableTest::id);
  if options.list && options.affected.is_empty() {
    if json_mode {
      let rows = if options.summary_only {
        vec![]
      } else {
        tests
          .iter()
          .map(|test| TestReportRow {
            id: test.id(),
            status: "selected",
            duration_ms: None,
            error: None,
          })
          .collect()
      };
      emit_test_report(
        output_format,
        &make_test_report("list", &tests, 0, 0, 0.0, options.summary_only, rows),
      );
    } else if !options.summary_only {
      for test in &tests {
        println!("{}", test.id());
      }
      println!("{} test(s)", tests.len());
    }
    return Ok(());
  }
  if tests.is_empty() {
    if json_mode {
      emit_test_report(
        output_format,
        &make_test_report(
          if options.list { "list" } else { "run" },
          &tests,
          0,
          0,
          0.0,
          options.summary_only,
          vec![],
        ),
      );
    }
    if let Some(error) = no_tests_matched_error(options) {
      return Err(error);
    }
    if !json_mode {
      println!("No tests matched.");
    }
    return Ok(());
  }

  let mut temp_snapshot = snapshot.clone();
  for (index, test) in tests.iter_mut().enumerate() {
    let file = temp_snapshot
      .files
      .get_mut(&test.namespace)
      .expect("test namespace should exist in temporary snapshot");
    let mut synthetic = format!("&calcit:test:{index}");
    while file.defs.contains_key(&synthetic) {
      synthetic.push('_');
    }
    let code = Cirru::List(vec![
      Cirru::leaf("defn"),
      Cirru::Leaf(Arc::from(synthetic.as_str())),
      Cirru::List(vec![]),
      test.code.clone(),
    ]);
    let mut entry = snapshot::CodeEntry::from_code(code);
    entry.schema = generated_zero_arg_fn_schema(calcit::calcit::DYNAMIC_TYPE.clone(), HashSet::new());
    file.defs.insert(synthetic.clone(), entry);
    test.synthetic_definition = synthetic;
  }

  {
    let mut program_data = program::PROGRAM_CODE_DATA.write().expect("open program data");
    *program_data = program::extract_program_data(&temp_snapshot)?;
  }
  program::register_program_source(&temp_snapshot);

  // Diagnostics from loading belong to `--check-only`; set them aside so the
  // blocking ones a test's own compilation raises are told apart (0.37.0).
  let load_advisories = runner::preprocess::take_advisories();
  let mut compile_errors = HashMap::new();
  if let Some(affected_ids) = &affected_ids {
    // `--affected` needs every candidate's static dependency graph. Ordinary
    // test runs compile lazily through `run_program_with_docs` below, so a
    // fail-fast run does not preprocess tests it will never execute.
    for test in &tests {
      // A failed compilation can cache dependencies before reporting errors.
      // Discard those new cache entries so later roots cannot silently reuse them.
      let checkpoint = program::checkpoint_compiled_program();
      let warnings = RefCell::new(Vec::new());
      let compiled =
        runner::preprocess::ensure_ns_def_compiled(&test.namespace, &test.synthetic_definition, &warnings, &CallStackList::default());
      // Drain this test's blocking advisories even when it failed to compile,
      // so they are not charged to the next test.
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
    tests.retain(|test| {
      compile_errors.contains_key(&test.id())
        || options
          .affected
          .iter()
          .any(|target| target == &format!("{}/{}", test.namespace, test.definition))
        || compiled_test_depends_on(&compiled, &compiled_by_id, test, affected_ids)
    });
  }

  if tests.is_empty() || options.list {
    for advisory in load_advisories.iter().cloned() {
      runner::preprocess::push_advisory(advisory);
    }
  }
  if tests.is_empty() {
    if json_mode {
      emit_test_report(
        output_format,
        &make_test_report(
          if options.list { "list" } else { "run" },
          &tests,
          0,
          0,
          0.0,
          options.summary_only,
          vec![],
        ),
      );
    }
    if let Some(error) = no_tests_matched_error(options) {
      return Err(error);
    } else if !json_mode {
      println!("No tests are affected.");
    }
    return Ok(());
  }

  if options.list {
    if json_mode {
      let rows = if options.summary_only {
        vec![]
      } else {
        tests
          .iter()
          .map(|test| TestReportRow {
            id: test.id(),
            status: "selected",
            duration_ms: None,
            error: None,
          })
          .collect()
      };
      emit_test_report(
        output_format,
        &make_test_report("list", &tests, 0, 0, 0.0, options.summary_only, rows),
      );
    } else if !options.summary_only {
      for test in &tests {
        println!("{}", test.id());
      }
      println!("{} test(s)", tests.len());
    }
    return Ok(());
  }

  if !json_mode {
    println!("Running {} test(s)...", tests.len());
  }
  let started = Instant::now();
  let mut passed = 0usize;
  let mut failures = Vec::new();
  let mut rows = Vec::new();
  for test in &tests {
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
    match result {
      Ok(()) => {
        passed += 1;
        if !json_mode && !options.summary_only {
          println!("  {} {id}", "PASS".green());
        }
        if !options.summary_only {
          rows.push(TestReportRow {
            id,
            status: "passed",
            duration_ms: Some(test_started.elapsed().as_secs_f64() * 1000.0),
            error: None,
          });
        }
      }
      Err(error) => {
        if !json_mode {
          println!("  {} {id}: {error}", "FAIL".red());
        }
        failures.push((id.clone(), error.clone()));
        if !options.summary_only {
          rows.push(TestReportRow {
            id,
            status: "failed",
            duration_ms: Some(test_started.elapsed().as_secs_f64() * 1000.0),
            error: Some(error),
          });
        }
        if options.fail_fast {
          break;
        }
      }
    }
  }

  for advisory in load_advisories {
    runner::preprocess::push_advisory(advisory);
  }
  let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
  if json_mode {
    emit_test_report(
      output_format,
      &make_test_report("run", &tests, passed, failures.len(), duration_ms, options.summary_only, rows),
    );
  } else {
    println!(
      "Test result: {} passed; {} failed; {:.2}ms",
      passed.to_string().green(),
      failures.len().to_string().red(),
      duration_ms
    );
  }
  if failures.is_empty() {
    Ok(())
  } else {
    Err(format!("{} test(s) failed", failures.len()))
  }
}

/// Blocking diagnostics (such as `E_UNBOUND_TYPE_SLOT`) raised while a test
/// compiled fail that test; the other advisories stay queued.
/// A test fails on an open type slot (#2627). Bare broad types and Options
/// erased to nil stay advisories here, so tests can still replay them.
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
  LocatedWarning::print_list(&blocking);
  Some(blocking.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))
}

fn join_test_errors(message: String, blocking: Option<String>) -> String {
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
