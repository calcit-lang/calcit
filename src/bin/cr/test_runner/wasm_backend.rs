use std::collections::{HashMap, HashSet};

use calcit::snapshot;

use super::{BackendTestOutcome, RunnableTest};

#[cfg(not(feature = "wasm"))]
pub(super) fn run_wasm_backend(
  _snapshot: &snapshot::Snapshot,
  _project_namespaces: &HashSet<String>,
  _tests: &[RunnableTest],
  _fail_fast: bool,
) -> Result<HashMap<String, BackendTestOutcome>, String> {
  Err("WASM test backend is not enabled in this build (compiled without the `wasm` feature)".to_owned())
}

#[cfg(feature = "wasm")]
pub(super) fn run_wasm_backend(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  tests: &[RunnableTest],
  fail_fast: bool,
) -> Result<HashMap<String, BackendTestOutcome>, String> {
  use std::cell::RefCell;
  use std::fs;
  use std::path::Path;
  use std::process::Command;
  use std::sync::Arc;
  use std::time::Instant;

  use calcit::calcit::CalcitTypeAnnotation;
  use calcit::call_stack::CallStackList;
  use calcit::{program, runner};
  use cirru_edn::EdnTag;
  use cirru_parser::Cirru;

  use super::super::examples::generated_zero_arg_fn_schema;
  use super::{TempDirGuard, install_snapshot_into_program, join_test_errors, take_blocking_test_advisories};

  #[derive(serde::Serialize)]
  struct WasmRunnerTask {
    id: String,
    qualified_export: String,
    bare_export: String,
    expect_trap: Option<String>,
  }

  #[derive(serde::Deserialize)]
  struct WasmRunnerResultRow {
    id: String,
    status: String,
    duration_ms: f64,
    error: Option<String>,
  }

  fn code_head_is(code: &Cirru, heads: &[&str]) -> bool {
    let Cirru::List(items) = code else {
      return false;
    };
    let Some(Cirru::Leaf(head)) = items.first() else {
      return false;
    };
    heads.contains(&head.as_ref())
  }

  const WASM_CORE_REPLAY_NS: &str = "calcit.test-replay-wasm";

  fn wasm_test_home_ns(test: &RunnableTest) -> &str {
    if calcit::calcit::is_bundled_core_ns(&test.namespace) {
      WASM_CORE_REPLAY_NS
    } else {
      &test.namespace
    }
  }

  fn build_wasm_test_snapshot(snapshot: &snapshot::Snapshot, tests: &[&RunnableTest]) -> snapshot::Snapshot {
    let mut temp = snapshot.clone();
    let schema = generated_zero_arg_fn_schema(
      Arc::new(CalcitTypeAnnotation::Unit),
      HashSet::from([EdnTag::from("state"), EdnTag::from("io")]),
    );
    for test in tests {
      let home_ns = wasm_test_home_ns(test);
      if !temp.files.contains_key(home_ns) {
        temp.files.insert(
          home_ns.to_owned(),
          snapshot::FileInSnapShot {
            ns: snapshot::NsEntry {
              doc: String::new(),
              code: Cirru::List(vec![Cirru::leaf("ns"), Cirru::leaf(home_ns)]),
            },
            defs: HashMap::new(),
          },
        );
      }
      if let Some(file) = temp.files.get_mut(home_ns) {
        let code = Cirru::List(vec![
          Cirru::leaf("defwasm-export"),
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

  fn compile_wasm_batch(
    snapshot: &snapshot::Snapshot,
    project_namespaces: &HashSet<String>,
    tests: &[&RunnableTest],
    initial_visited: &HashSet<String>,
  ) -> Result<Vec<u8>, String> {
    let _checkpoint = program::checkpoint_compiled_program();
    let wasm_snapshot = build_wasm_test_snapshot(snapshot, tests);
    install_snapshot_into_program(&wasm_snapshot)?;

    let warnings = RefCell::new(Vec::new());
    let call_stack = CallStackList::default();
    let mut visited_defs: HashSet<String> = initial_visited.clone();
    let mut reachable_namespaces: HashSet<String> = project_namespaces
      .iter()
      .filter(|ns| !calcit::calcit::is_bundled_core_ns(ns))
      .cloned()
      .collect();

    let (preprocess_res, traced) = runner::preprocess::with_visited_defs_trace(|| -> Result<(), String> {
      for test in tests {
        let home_ns = wasm_test_home_ns(test);
        reachable_namespaces.insert(home_ns.to_owned());
        runner::preprocess::ensure_ns_def_compiled(home_ns, &test.synthetic_definition, &warnings, &call_stack)
          .map_err(|failure| failure.headline())?;
      }
      Ok(())
    });
    preprocess_res?;
    visited_defs.extend(traced);
    for test in tests {
      visited_defs.insert(format!("{}/{}", wasm_test_home_ns(test), test.synthetic_definition));
    }

    let blocking = take_blocking_test_advisories();
    if let Some(error) = blocking {
      return Err(error);
    }
    let include_core = project_namespaces.contains(calcit::calcit::CORE_NS);
    let filtered_warnings: Vec<_> = warnings
      .into_inner()
      .into_iter()
      .filter(|w| include_core || w.location().ns.as_ref() != calcit::calcit::CORE_NS)
      .collect();
    if !filtered_warnings.is_empty() {
      return Err(format!(
        "Found {} error(s) during WASM preprocessing: {}",
        filtered_warnings.len(),
        filtered_warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
      ));
    }

    // Collect reachable namespaces discovered during macro expansion.
    for fqn in &visited_defs {
      if let Some((ns, _)) = fqn.rsplit_once('/')
        && !calcit::calcit::is_bundled_core_ns(ns)
        && wasm_snapshot.files.contains_key(ns)
      {
        reachable_namespaces.insert(ns.to_owned());
      }
    }

    let first = tests[0];
    let first_home_ns = wasm_test_home_ns(first).to_owned();
    let compiled = program::clone_entry_compiled_program_snapshot()?;
    for test in tests {
      let home_ns = wasm_test_home_ns(test);
      calcit_wasm::validate_perceus_target_in_program(
        &compiled,
        &reachable_namespaces,
        Some(&visited_defs),
        home_ns,
        &test.synthetic_definition,
        false,
      )?;
    }

    let mut typed_program = calcit::typed_ir::lower_compiled_program(&compiled, Some(&reachable_namespaces))?;
    let reachability_roots: Vec<(String, String)> = tests
      .iter()
      .map(|t| (wasm_test_home_ns(t).to_owned(), t.synthetic_definition.clone()))
      .collect();

    let root_refs: Vec<(&str, &str)> = reachability_roots.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect();
    let reachable_typed_defs = calcit::typed_ir::collect_reachable_typed_defs(&typed_program, &root_refs);
    for (ns, module) in &mut typed_program.modules {
      let file_opt = wasm_snapshot.files.get(ns.as_ref());
      module.defs.retain(|def_name, _| {
        if file_opt
          .and_then(|file| file.defs.get(def_name.as_ref()))
          .is_some_and(|e| code_head_is(&e.code, &["deftype", "defmacro"]))
        {
          return false;
        }
        reachable_typed_defs.contains(&(ns.clone(), def_name.clone())) || def_name.starts_with("&calcit:test:")
      });
    }

    calcit_wasm::wasm_cli::normalize_typed_program_for_perceus(&mut typed_program);

    let (_lint_report, lint_errors) = calcit::typed_ir_lint::lint_typed_program(&typed_program);
    if !lint_errors.is_empty() {
      let details = lint_errors
        .iter()
        .map(|err| format!("{} [{}]: {}", err.owner, err.kind, err.message))
        .collect::<Vec<_>>()
        .join("\n  - ");
      return Err(format!(
        "wasm rejected unsupported host or untyped construct(s) in Typed Core IR ({} error(s)):\n  - {}",
        lint_errors.len(),
        details
      ));
    }

    let audit = calcit::typed_ir::audit_static_core_ir(&typed_program);
    if !audit.is_clean_static_core() {
      let mut details = Vec::new();
      for item in &audit.js_host_boundary_expressions {
        details.push(format!("{item} [js-host-boundary]: JS/host boundary construct"));
      }
      for item in &audit.opaque_expressions {
        details.push(format!("{item} [opaque-node]: unsupported opaque construct"));
      }
      for item in &audit.dynamic_expressions {
        details.push(format!("{item} [dynamic-leakage]: untyped Dynamic expression"));
      }
      return Err(format!(
        "wasm requires portable Static Core IR ({} unsupported construct(s)):\n  - {}",
        details.len(),
        details.join("\n  - ")
      ));
    }

    calcit_wasm::emit_perceus_wasm_module(
      &typed_program,
      &calcit_wasm::PerceusWasmOptions {
        entry: Some((first_home_ns, first.synthetic_definition.clone())),
        wasi: false,
        boundary: calcit_wasm::WasmBoundary::Native,
        entry_package_namespaces: Some(reachable_namespaces),
        ..Default::default()
      },
    )
    .map_err(|err| format!("wasm codegen failed: {err}"))
  }

  fn execute_wasm_batch(
    wasm_bytes: &[u8],
    tests: &[&RunnableTest],
    fail_fast: bool,
  ) -> Result<HashMap<String, BackendTestOutcome>, String> {
    let temp_dir = TempDirGuard::new("calcit-test-wasm")?;
    let wasm_path = temp_dir.0.join("program.wasm");
    fs::write(&wasm_path, wasm_bytes).map_err(|err| format!("Failed to write WASM test module: {err}"))?;

    let tasks: Vec<WasmRunnerTask> = tests
      .iter()
      .map(|test| WasmRunnerTask {
        id: test.id(),
        qualified_export: format!("{}/{}", wasm_test_home_ns(test), test.synthetic_definition),
        bare_export: test.synthetic_definition.clone(),
        expect_trap: test.expect_trap.clone(),
      })
      .collect();

    let tasks_json = serde_json::to_string(&tasks).map_err(|err| format!("Failed to serialize WASM test tasks: {err}"))?;
    let results_path = temp_dir.0.join(".calcit-wasm-test-results.json");
    let runner_path = temp_dir.0.join(".calcit-wasm-test-runner.mjs");
    fs::write(&runner_path, wasm_runner_script(&wasm_path, &tasks_json, &results_path, fail_fast))
      .map_err(|err| format!("Failed to write WASM test runner: {err}"))?;

    let output = Command::new("node")
      .arg(&runner_path)
      .current_dir(&temp_dir.0)
      .output()
      .map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
          "WASM test backend requires Node.js (`node`) in PATH to instantiate WebAssembly modules".to_owned()
        } else {
          format!("Failed to start Node.js for WASM tests: {err}")
        }
      })?;

    if !results_path.exists() {
      let stderr = String::from_utf8_lossy(&output.stderr);
      let stdout = String::from_utf8_lossy(&output.stdout);
      return Err(format!(
        "WASM test runner exited with status {} without producing results:\n{}\n{}",
        output.status,
        stdout.trim(),
        stderr.trim()
      ));
    }

    let raw_results = fs::read_to_string(&results_path).map_err(|err| format!("Failed to read WASM test results: {err}"))?;
    let parsed: Vec<WasmRunnerResultRow> =
      serde_json::from_str(&raw_results).map_err(|err| format!("Failed to parse WASM test results JSON: {err}"))?;

    let mut outcomes = HashMap::with_capacity(parsed.len());
    for row in parsed {
      let outcome = if row.status == "passed" {
        BackendTestOutcome::passed(row.duration_ms)
      } else {
        BackendTestOutcome::failed(row.duration_ms, row.error.unwrap_or_else(|| "WASM test failed".to_owned()))
      };
      outcomes.insert(row.id, outcome);
    }
    Ok(outcomes)
  }

  fn wasm_runner_script(wasm_path: &Path, tasks_json: &str, results_path: &Path, fail_fast: bool) -> String {
    let wasm_path_json = serde_json::to_string(&wasm_path.to_string_lossy().as_ref()).expect("wasm path should serialize");
    let results_path_json = serde_json::to_string(&results_path.to_string_lossy().as_ref()).expect("results path should serialize");
    let fail_fast_lit = if fail_fast { "true" } else { "false" };
    format!(
      r#"import {{ readFileSync, writeFileSync }} from "node:fs";
import {{ performance }} from "node:perf_hooks";

const wasmPath = {wasm_path_json};
const tasks = {tasks_json};
const resultsPath = {results_path_json};
const failFast = {fail_fast_lit};

const wasmBytes = readFileSync(wasmPath);
const module = new WebAssembly.Module(wasmBytes);

let instance;
let stdoutTrace = [];
let stderrTrace = [];

const readPerceusValue = (value) => {{
  const memory = new DataView(instance.exports.memory.buffer);
  if (Number.isInteger(value) && value >= 16 && value + 12 <= memory.byteLength) {{
    const descId = memory.getInt32(value + 4, true) & 0xffff;
    if (descId === 1) {{
      const length = memory.getInt32(value + 8, true);
      if (length >= 0 && value + 12 + length <= memory.byteLength) {{
        return new TextDecoder().decode(new Uint8Array(memory.buffer, value + 12, length));
      }}
    }}
  }}
  return String(value);
}};

const imports = {{}};
for (const {{ module: ns, name, kind }} of WebAssembly.Module.imports(module)) {{
  if (kind !== "function") {{
    throw new Error(`unexpected WASM import kind: ${{ns}}.${{name}} ${{kind}}`);
  }}
  (imports[ns] ??= {{}})[name] = () => {{
    throw new Error(`unexpected host call: ${{ns}}.${{name}}`);
  }};
}}
if (imports.math) {{
  for (const name of Object.keys(imports.math)) {{
    if (typeof Math[name] === "function") {{
      imports.math[name] = Math[name];
    }}
  }}
}}
if (imports.io?.log_str) {{
  imports.io.log_str = (ptr) => {{ stdoutTrace.push(readPerceusValue(ptr)); return 0; }};
}}
if (imports.io?.log_value) {{
  imports.io.log_value = (value) => {{ stdoutTrace.push(readPerceusValue(value)); return 0; }};
}}
if (imports.io?.log_line) {{
  imports.io.log_line = (channel, ptr) => {{
    const line = readPerceusValue(ptr);
    if (channel === 2) stderrTrace.push(line);
    else if (channel === 1) stdoutTrace.push(line);
    else throw new Error(`invalid WASM log channel: ${{channel}}`);
    return 0;
  }};
}}

const createInstance = () => {{
  const inst = new WebAssembly.Instance(module, imports);
  if (typeof inst.exports.__perceus_init_globals === "function") {{
    inst.exports.__perceus_init_globals();
  }}
  return inst;
}};

instance = createInstance();
const results = [];

for (const task of tasks) {{
  stdoutTrace = [];
  stderrTrace = [];
  const started = performance.now();
  try {{
    const fn = instance.exports[task.qualified_export] ?? instance.exports[task.bare_export];
    if (typeof fn !== "function") {{
      throw new Error(`Exported WASM test function not found: ${{task.qualified_export}} / ${{task.bare_export}}`);
    }}
    fn();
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
    const duration_ms = performance.now() - started;
    const message = String(error?.message ?? error);
    if (task.expect_trap !== null && task.expect_trap !== undefined) {{
      if (message.startsWith("unexpected host call:")) {{
        results.push({{ id: task.id, status: "failed", duration_ms, error: message }});
        if (failFast) break;
      }} else {{
        results.push({{ id: task.id, status: "passed", duration_ms, error: null }});
      }}
    }} else {{
      const combined = [...stderrTrace.filter((line) => line.trim() !== ""), ...stdoutTrace.filter((line) => line.trim() !== ""), message].join("\n");
      results.push({{ id: task.id, status: "failed", duration_ms, error: combined }});
      if (failFast) break;
    }}
    // Re-instantiate after a trap so later tests run on a clean linear memory.
    instance = createInstance();
  }}
}}

writeFileSync(resultsPath, JSON.stringify(results));
"#
    )
  }

  let _backend_checkpoint = program::checkpoint_compiled_program();
  let test_refs: Vec<&RunnableTest> = tests.iter().collect();
  let wasm_snapshot = build_wasm_test_snapshot(snapshot, &test_refs);
  install_snapshot_into_program(&wasm_snapshot)?;

  // First preprocess each test independently so preprocess errors are attributed per-test.
  let mut outcomes: HashMap<String, BackendTestOutcome> = HashMap::with_capacity(tests.len());
  let mut preprocessed: Vec<&RunnableTest> = Vec::with_capacity(tests.len());
  let mut traced_by_test: HashMap<String, HashSet<String>> = HashMap::with_capacity(tests.len());
  for test in tests {
    let started = Instant::now();
    let checkpoint = program::checkpoint_compiled_program();
    let warnings = RefCell::new(Vec::new());
    let home_ns = wasm_test_home_ns(test);
    let (compiled, traced) = runner::preprocess::with_visited_defs_trace(|| {
      runner::preprocess::ensure_ns_def_compiled(home_ns, &test.synthetic_definition, &warnings, &CallStackList::default())
    });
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
        "Found {} errors, WASM test blocked: {}",
        warnings.len(),
        warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
      );
      outcomes.insert(test.id(), BackendTestOutcome::failed(elapsed_ms, msg));
      if fail_fast {
        return Ok(outcomes);
      }
    } else {
      checkpoint.commit();
      traced_by_test.insert(test.id(), traced);
      preprocessed.push(test);
    }
  }

  if preprocessed.is_empty() {
    return Ok(outcomes);
  }

  let all_traced: HashSet<String> = traced_by_test.values().flat_map(|s| s.iter().cloned()).collect();
  match compile_wasm_batch(snapshot, project_namespaces, &preprocessed, &all_traced) {
    Ok(wasm_bytes) => {
      let batch_outcomes = execute_wasm_batch(&wasm_bytes, &preprocessed, fail_fast)?;
      outcomes.extend(batch_outcomes);
      Ok(outcomes)
    }
    Err(batch_err) => {
      if preprocessed.len() == 1 {
        outcomes.insert(preprocessed[0].id(), BackendTestOutcome::failed(0.0, batch_err));
        return Ok(outcomes);
      }
      // Fall back to per-test compilation so one unsupported test cannot mask others.
      for test in preprocessed {
        let started = Instant::now();
        let single_traced = traced_by_test.get(&test.id()).cloned().unwrap_or_default();
        match compile_wasm_batch(snapshot, project_namespaces, &[test], &single_traced) {
          Ok(wasm_bytes) => {
            let single_outcomes = execute_wasm_batch(&wasm_bytes, &[test], fail_fast)?;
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
