use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use calcit::calcit::CalcitTypeAnnotation;
use calcit::call_stack::CallStackList;
use calcit::{builtins, codegen, program, runner, snapshot};
use cirru_edn::EdnTag;
use cirru_parser::Cirru;

use super::super::examples::generated_zero_arg_fn_schema;
use super::{
  BackendTestOutcome, RunnableTest, TempDirGuard, install_snapshot_into_program, join_test_errors, take_blocking_test_advisories,
};

const JS_REPLAY_NS: &str = "calcit.test-replay-js";
const JS_REPLAY_MAIN: &str = "main!";

struct RunningModeGuard;

impl RunningModeGuard {
  fn enter(mode: builtins::effects::CliRunningMode) -> Result<Self, String> {
    builtins::effects::modify_cli_running_mode(mode)?;
    Ok(Self)
  }
}

impl Drop for RunningModeGuard {
  fn drop(&mut self) {
    let _ = builtins::effects::modify_cli_running_mode(builtins::effects::CliRunningMode::Eval);
  }
}

#[derive(serde::Serialize)]
struct JsRunnerTask {
  id: String,
  module_file: String,
  export_name: String,
  legacy_export_name: String,
  expect_trap: Option<String>,
}

#[derive(serde::Deserialize)]
struct JsRunnerResultRow {
  id: String,
  status: String,
  duration_ms: f64,
  error: Option<String>,
}

pub(super) fn run_js_backend(
  snapshot: &snapshot::Snapshot,
  tests: &[RunnableTest],
  fail_fast: bool,
) -> Result<HashMap<String, BackendTestOutcome>, String> {
  let _mode_guard = RunningModeGuard::enter(builtins::effects::CliRunningMode::Js)?;
  let _backend_checkpoint = program::checkpoint_compiled_program();

  let js_snapshot = build_js_test_snapshot(snapshot, tests);
  install_snapshot_into_program(&js_snapshot)?;

  let mut outcomes: HashMap<String, BackendTestOutcome> = HashMap::with_capacity(tests.len());
  let mut compiled_tests: Vec<&RunnableTest> = Vec::with_capacity(tests.len());

  for test in tests {
    let started = Instant::now();
    let checkpoint = program::checkpoint_compiled_program();
    let warnings = RefCell::new(Vec::new());
    let compiled =
      runner::preprocess::ensure_ns_def_compiled(&test.namespace, &test.synthetic_definition, &warnings, &CallStackList::default());
    let blocking = take_blocking_test_advisories();
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    if let Err(failure) = compiled {
      outcomes.insert(
        test.id(),
        BackendTestOutcome::failed(elapsed_ms, join_test_errors(failure.headline(), blocking)),
      );
      if fail_fast {
        return Ok(outcomes);
      }
    } else if let Some(error) = blocking {
      outcomes.insert(test.id(), BackendTestOutcome::failed(elapsed_ms, error));
      if fail_fast {
        return Ok(outcomes);
      }
    } else if !warnings.borrow().is_empty() {
      let warnings = warnings.borrow();
      let msg = format!(
        "Found {} errors, JS test blocked: {}",
        warnings.len(),
        warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
      );
      outcomes.insert(test.id(), BackendTestOutcome::failed(elapsed_ms, msg));
      if fail_fast {
        return Ok(outcomes);
      }
    } else {
      checkpoint.commit();
      compiled_tests.push(test);
    }
  }

  if compiled_tests.is_empty() {
    return Ok(outcomes);
  }

  match compile_and_run_js_batch(snapshot, &compiled_tests, fail_fast) {
    Ok(batch_outcomes) => {
      outcomes.extend(batch_outcomes);
      Ok(outcomes)
    }
    Err(batch_err) => {
      if compiled_tests.len() == 1 {
        outcomes.insert(compiled_tests[0].id(), BackendTestOutcome::failed(0.0, batch_err));
        return Ok(outcomes);
      }
      // Fall back to per-test compilation so one unsupported test cannot mask others.
      for test in compiled_tests {
        let started = Instant::now();
        match compile_and_run_js_batch(snapshot, &[test], fail_fast) {
          Ok(single_outcomes) => {
            let failed = single_outcomes.values().any(|o| o.status == "failed");
            outcomes.extend(single_outcomes);
            if fail_fast && failed {
              break;
            }
          }
          Err(err) => {
            outcomes.insert(test.id(), BackendTestOutcome::failed(started.elapsed().as_secs_f64() * 1000.0, err));
            if fail_fast {
              break;
            }
          }
        }
      }
      Ok(outcomes)
    }
  }
}

fn build_js_test_snapshot(snapshot: &snapshot::Snapshot, tests: &[RunnableTest]) -> snapshot::Snapshot {
  let mut temp = snapshot.clone();
  let schema = generated_zero_arg_fn_schema(
    Arc::new(CalcitTypeAnnotation::Unit),
    HashSet::from([EdnTag::from("state"), EdnTag::from("io")]),
  );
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

fn build_js_batch_snapshot(snapshot: &snapshot::Snapshot, tests: &[&RunnableTest]) -> snapshot::Snapshot {
  let owned: Vec<RunnableTest> = tests.iter().map(|t| (*t).clone()).collect();
  let mut temp = build_js_test_snapshot(snapshot, &owned);

  let mut require_rules = vec![Cirru::leaf(":require")];
  let mut seen_ns = HashSet::new();
  for test in tests {
    if seen_ns.insert(test.namespace.as_str()) {
      require_rules.push(Cirru::List(vec![
        Cirru::Leaf(Arc::from(test.namespace.as_str())),
        Cirru::leaf(":as"),
        Cirru::Leaf(Arc::from(test.namespace.as_str())),
      ]));
    }
  }

  let mut main_body = vec![Cirru::leaf("defn"), Cirru::leaf(JS_REPLAY_MAIN), Cirru::List(vec![])];
  for test in tests {
    main_body.push(Cirru::List(vec![Cirru::Leaf(Arc::from(format!(
      "{}/{}",
      test.namespace, test.synthetic_definition
    )))]));
  }
  main_body.push(Cirru::leaf("&unit"));

  let mut main_entry = snapshot::CodeEntry::from_code(Cirru::List(main_body));
  main_entry.schema = generated_zero_arg_fn_schema(
    Arc::new(CalcitTypeAnnotation::Unit),
    HashSet::from([EdnTag::from("state"), EdnTag::from("io")]),
  );

  let mut defs = HashMap::new();
  defs.insert(JS_REPLAY_MAIN.to_owned(), main_entry);

  let ns_code = Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf(JS_REPLAY_NS), Cirru::List(require_rules)]);
  temp.files.insert(
    JS_REPLAY_NS.to_owned(),
    snapshot::FileInSnapShot {
      ns: snapshot::NsEntry {
        doc: String::new(),
        code: ns_code,
      },
      defs,
    },
  );
  temp
}

fn compile_and_run_js_batch(
  snapshot: &snapshot::Snapshot,
  tests: &[&RunnableTest],
  fail_fast: bool,
) -> Result<HashMap<String, BackendTestOutcome>, String> {
  let _checkpoint = program::checkpoint_compiled_program();
  let batch_snapshot = build_js_batch_snapshot(snapshot, tests);
  install_snapshot_into_program(&batch_snapshot)?;

  let warnings = RefCell::new(Vec::new());
  runner::preprocess::ensure_ns_def_compiled(JS_REPLAY_NS, JS_REPLAY_MAIN, &warnings, &CallStackList::default())
    .map_err(|failure| failure.headline())?;
  let blocking = take_blocking_test_advisories();
  if let Some(error) = blocking {
    return Err(error);
  }
  if !warnings.borrow().is_empty() {
    let warnings = warnings.borrow();
    return Err(format!(
      "Found {} errors, JS test blocked: {}",
      warnings.len(),
      warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
    ));
  }

  let compiled = program::clone_entry_compiled_program_snapshot()?;
  let typed_program = calcit::typed_ir::lower_compiled_program(&compiled, None)?;

  let temp_dir = TempDirGuard::new("calcit-test-js")?;
  let emit_options = codegen::typed_ir_codegen::TypedJsEmitOptions {
    reload_fn: None,
    ..codegen::typed_ir_codegen::TypedJsEmitOptions::default()
  };
  codegen::typed_ir_codegen::emit_typed_js_to_dir(&typed_program, JS_REPLAY_NS, JS_REPLAY_MAIN, &temp_dir.0, &emit_options).map_err(
    |errors| {
      format!(
        "typed-ir JS codegen failed ({} error(s)):\n  - {}",
        errors.len(),
        errors.join("\n  - ")
      )
    },
  )?;

  maybe_link_node_modules(&temp_dir.0);

  let tasks: Vec<JsRunnerTask> = tests
    .iter()
    .map(|test| {
      let stem = codegen::typed_ir_codegen::mangle_file_stem(&test.namespace);
      JsRunnerTask {
        id: test.id(),
        module_file: format!("./{stem}.mjs"),
        export_name: codegen::typed_ir_codegen::mangle_ident(&test.synthetic_definition),
        legacy_export_name: codegen::emit_js::escape_symbol_for_js(&test.synthetic_definition),
        expect_trap: test.expect_trap.clone(),
      }
    })
    .collect();

  let tasks_json = serde_json::to_string(&tasks).map_err(|err| format!("Failed to serialize JS test tasks: {err}"))?;
  let results_path = temp_dir.0.join(".calcit-test-results.json");
  let runner_path = temp_dir.0.join(".calcit-test-runner.mjs");
  fs::write(&runner_path, js_runner_script(&tasks_json, &results_path, fail_fast))
    .map_err(|err| format!("Failed to write JS test runner: {err}"))?;

  let output = Command::new("node")
    .arg(&runner_path)
    .current_dir(&temp_dir.0)
    .output()
    .map_err(|err| {
      if err.kind() == std::io::ErrorKind::NotFound {
        "JS test backend requires Node.js (`node`) in PATH".to_owned()
      } else {
        format!("Failed to start Node.js for JS tests: {err}")
      }
    })?;

  if !results_path.exists() {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    return Err(format!(
      "Node.js test runner exited with status {} without producing results:\n{}\n{}",
      output.status,
      stdout.trim(),
      stderr.trim()
    ));
  }

  let raw_results = fs::read_to_string(&results_path).map_err(|err| format!("Failed to read JS test results: {err}"))?;
  let parsed: Vec<JsRunnerResultRow> =
    serde_json::from_str(&raw_results).map_err(|err| format!("Failed to parse JS test results JSON: {err}"))?;

  let mut outcomes = HashMap::with_capacity(parsed.len());
  for row in parsed {
    let outcome = if row.status == "passed" {
      BackendTestOutcome::passed(row.duration_ms)
    } else {
      BackendTestOutcome::failed(row.duration_ms, row.error.unwrap_or_else(|| "JS test failed".to_owned()))
    };
    outcomes.insert(row.id, outcome);
  }
  Ok(outcomes)
}

fn maybe_link_node_modules(temp_dir: &Path) {
  #[cfg(unix)]
  {
    let candidate = std::env::current_dir().ok().map(|dir| dir.join("node_modules"));
    if let Some(node_modules) = candidate
      && node_modules.is_dir()
    {
      let _ = std::os::unix::fs::symlink(node_modules, temp_dir.join("node_modules"));
    }
  }
}

fn js_runner_script(tasks_json: &str, results_path: &Path, fail_fast: bool) -> String {
  let results_path_json = serde_json::to_string(&results_path.to_string_lossy().as_ref()).expect("results path should serialize");
  let fail_fast_lit = if fail_fast { "true" } else { "false" };
  format!(
    r#"import {{ readdirSync, readFileSync, writeFileSync }} from "node:fs";
import {{ join }} from "node:path";
import {{ performance }} from "node:perf_hooks";

const tasks = {tasks_json};
const resultsPath = {results_path_json};
const failFast = {fail_fast_lit};

globalThis.__calcit_injections__ = {{
  read_file: (path) => readFileSync(path, "utf8"),
  read_dir: (path, recursive) => readdirSync(path, {{ recursive: recursive === true }}).map((item) => join(path, item)),
}};

const modules = new Map();
const results = [];

for (const task of tasks) {{
  const started = performance.now();
  const stderr = [];
  const original = {{ log: console.log, error: console.error, warn: console.warn }};
  console.log = () => {{}};
  console.error = console.warn = (...values) => stderr.push(values.join(" "));
  try {{
    let mod = modules.get(task.module_file);
    if (!mod) {{
      mod = await import(task.module_file);
      modules.set(task.module_file, mod);
    }}
    const fn = mod[task.export_name] ?? mod[task.legacy_export_name];
    if (typeof fn !== "function") {{
      throw new Error(`Exported JS test function not found: ${{task.export_name}} / ${{task.legacy_export_name}}`);
    }}
    fn();
    Object.assign(console, original);
    const duration_ms = performance.now() - started;
    if (task.expect_trap !== null && task.expect_trap !== undefined) {{
      const suffix = task.expect_trap ? ` containing \`${{task.expect_trap}}\`` : "";
      results.push({{
        id: task.id,
        status: "failed",
        duration_ms,
        error: `expected runtime trap${{suffix}}, but test returned normally`,
      }});
      if (failFast) break;
    }} else {{
      results.push({{ id: task.id, status: "passed", duration_ms, error: null }});
    }}
  }} catch (error) {{
    Object.assign(console, original);
    const duration_ms = performance.now() - started;
    const message = String(error?.message ?? error);
    const fullError = [...stderr.filter((line) => line.trim() !== ""), message, String(error?.stack ?? "")].join("\n");
    if (task.expect_trap !== null && task.expect_trap !== undefined) {{
      if (task.expect_trap === "" || fullError.includes(task.expect_trap)) {{
        results.push({{ id: task.id, status: "passed", duration_ms, error: null }});
      }} else {{
        results.push({{
          id: task.id,
          status: "failed",
          duration_ms,
          error: `expected runtime trap containing \`${{task.expect_trap}}\`, got: ${{message}}`,
        }});
        if (failFast) break;
      }}
    }} else {{
      const combined = [...stderr.filter((line) => line.trim() !== ""), message].join("\n");
      results.push({{ id: task.id, status: "failed", duration_ms, error: combined }});
      if (failFast) break;
    }}
  }}
}}

writeFileSync(resultsPath, JSON.stringify(results));
"#
  )
}
