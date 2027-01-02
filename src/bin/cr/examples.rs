use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use calcit::calcit::{CalcitFnTypeAnnotation, CalcitTypeAnnotation, LocatedWarning, SchemaKind};
use calcit::{ProgramEntries, codegen, program, snapshot};
use cirru_edn::EdnTag;
use cirru_parser::Cirru;
use colored::Colorize;

use super::codegen_run::{CodegenTarget, run_codegen};

pub(crate) fn run_check_examples(
  target_ns: &str,
  target_def: Option<&str>,
  js_mode: bool,
  emit_path: &str,
  snapshot: &snapshot::Snapshot,
) -> Result<(), String> {
  match (js_mode, target_def) {
    (true, Some(definition)) => println!("Checking JavaScript examples for definition: {target_ns}/{definition}"),
    (true, None) => println!("Checking JavaScript examples in namespace: {target_ns}"),
    (false, Some(definition)) => println!("Checking examples for definition: {target_ns}/{definition}"),
    (false, None) => println!("Checking examples in namespace: {target_ns}"),
  }

  // Find the target namespace
  let file_data = snapshot
    .files
    .get(target_ns)
    .ok_or_else(|| format!("Namespace '{target_ns}' not found"))?;

  if let Some(definition) = target_def
    && !file_data.defs.contains_key(definition)
  {
    return Err(format!("Definition '{target_ns}/{definition}' not found"));
  }

  // Collect all functions with examples
  let mut functions_with_examples = Vec::new();
  let mut functions_without_examples = Vec::new();
  let mut total_examples = 0;

  for (def_name, code_entry) in &file_data.defs {
    if target_def.is_some_and(|target| target != def_name) {
      continue;
    }
    if !code_entry.examples.is_empty() {
      functions_with_examples.push((def_name.clone(), code_entry.examples.len()));
      total_examples += code_entry.examples.len();
    } else {
      functions_without_examples.push(def_name.clone());
    }
  }

  if functions_with_examples.is_empty() {
    println!("No functions with examples found in namespace '{target_ns}'");
    return Ok(());
  }

  // Create a synthetic function that runs all examples
  let mut example_calls = Vec::new();

  for (def_name, code_entry) in &file_data.defs {
    if target_def.is_some_and(|target| target != def_name) {
      continue;
    }
    if !code_entry.examples.is_empty() {
      // Add println before examples: println $ str &newline "|-- run examples for: " def "| --"
      example_calls.push(Cirru::List(vec![
        Cirru::Leaf(Arc::from("println")),
        Cirru::List(vec![
          Cirru::Leaf(Arc::from("str")),
          Cirru::Leaf(Arc::from("&newline")),
          Cirru::Leaf(Arc::from("|-- run examples for: ")),
          Cirru::Leaf(Arc::from(format!("|{def_name}"))),
          Cirru::Leaf(Arc::from("| --")),
        ]),
      ]));
    }
    for example in &code_entry.examples {
      example_calls.push(example.clone());
    }
  }

  // Create the check function as a function definition
  let check_function_code = if example_calls.is_empty() {
    Cirru::List(vec![
      Cirru::Leaf(Arc::from("defn")),
      Cirru::Leaf(Arc::from("&calcit:check-examples")),
      Cirru::List(vec![]), // empty parameter list
      Cirru::Leaf(Arc::from("&unit")),
    ])
  } else {
    let mut fn_body = vec![Cirru::Leaf(Arc::from("do"))];
    fn_body.extend(example_calls);
    fn_body.push(Cirru::Leaf(Arc::from("&unit")));

    Cirru::List(vec![
      Cirru::Leaf(Arc::from("defn")),
      Cirru::Leaf(Arc::from("&calcit:check-examples")),
      Cirru::List(vec![]), // empty parameter list
      Cirru::List(fn_body),
    ])
  };

  // Create a temporary snapshot with the check function
  let mut temp_snapshot = snapshot.clone();
  let check_fn_name = "&calcit:check-examples".to_string();

  if let Some(file_data) = temp_snapshot.files.get_mut(target_ns) {
    file_data.defs.insert(
      check_fn_name.clone(),
      snapshot::CodeEntry {
        doc: "Generated function to check all examples in this namespace".to_string(),
        examples: Vec::new(),
        tests: Vec::new(),
        tags: HashSet::new(),
        code: check_function_code,
        schema: check_examples_schema(),
        ffi: None,
      },
    );
  }

  // Update program data
  {
    let mut prgm = { program::PROGRAM_CODE_DATA.write().expect("open program data") };
    *prgm = program::extract_program_data(&temp_snapshot)?;
  }
  program::register_program_source(&temp_snapshot);

  // Run the check function
  let started_time = Instant::now();
  println!("Running {total_examples} examples...");

  let result = if js_mode {
    run_js_examples(target_ns, &check_fn_name, emit_path)
  } else {
    calcit::run_program_with_docs(Arc::from(target_ns), Arc::from(check_fn_name.as_str()), &[])
      .map(|_| ())
      .map_err(|err| {
        LocatedWarning::print_list(&err.warnings);
        err.msg
      })
  };

  let duration = Instant::now().duration_since(started_time);

  match result {
    Ok(()) => {
      println!("{}", format!("took {}ms: ok", duration.as_micros() as f64 / 1000.0).dimmed());

      // Print summary
      println!("\n{}", "=== Examples Check Summary ===".bold());
      println!("Namespace: {}", target_ns.cyan());
      if let Some(definition) = target_def {
        println!("Definition: {}", definition.cyan());
      }
      println!("Functions with examples: {}", functions_with_examples.len().to_string().green());
      println!("Total examples run: {}", total_examples.to_string().green());
      println!(
        "Functions without examples: {}",
        functions_without_examples.len().to_string().yellow()
      );

      if !functions_with_examples.is_empty() {
        println!("\n{}", "Functions with examples:".bold());
        for (name, count) in &functions_with_examples {
          println!("  {} ({} examples)", name.green(), count.to_string().cyan());
        }
      }

      if !functions_without_examples.is_empty() {
        println!("\n{}", "Functions without examples:".bold());
        let display_count = std::cmp::min(functions_without_examples.len(), 32);
        let names_to_show: Vec<String> = functions_without_examples
          .iter()
          .take(display_count)
          .map(|name| name.yellow().to_string())
          .collect();

        let display_text = if functions_without_examples.len() > 32 {
          format!("  {} ...", names_to_show.join(" "))
        } else {
          format!("  {}", names_to_show.join(" "))
        };

        println!("{display_text}");
      }

      Ok(())
    }
    Err(e) => Err(format!("Failed to run examples: {e}")),
  }
}

fn run_js_examples(target_ns: &str, check_fn_name: &str, emit_path: &str) -> Result<(), String> {
  let check_fn_path = format!("{target_ns}/{check_fn_name}");
  let entries = ProgramEntries {
    init_fn: Arc::from(check_fn_path.clone()),
    reload_fn: Arc::from(check_fn_path),
    init_def: Arc::from(check_fn_name),
    init_ns: Arc::from(target_ns),
    reload_ns: Arc::from(target_ns),
    reload_def: Arc::from(check_fn_name),
  };
  run_codegen(&entries, emit_path, CodegenTarget::Js, false)?;

  let runner_path = Path::new(emit_path).join(format!(".calcit-check-examples-{}.mjs", std::process::id()));
  fs::write(&runner_path, js_examples_runner_source(target_ns, check_fn_name))
    .map_err(|err| format!("Failed to write JavaScript examples runner at {}: {err}", runner_path.display()))?;

  let status = std::process::Command::new("node")
    .arg(&runner_path)
    .status()
    .map_err(|err| format!("Failed to start Node.js for JavaScript examples: {err}"));
  let _ = fs::remove_file(&runner_path);

  match status {
    Ok(status) if status.success() => Ok(()),
    Ok(status) => Err(format!("JavaScript examples exited with status {status}")),
    Err(err) => Err(err),
  }
}

pub(crate) fn js_examples_runner_source(target_ns: &str, check_fn_name: &str) -> String {
  let module_path = serde_json::to_string(&format!("./{target_ns}.mjs")).expect("JavaScript module path should serialize");
  let check_fn = codegen::emit_js::escape_symbol_for_js(check_fn_name);
  format!("import * as examples from {module_path};\nexamples.{check_fn}();\n")
}

pub(crate) fn generated_zero_arg_fn_schema(
  return_type: Arc<CalcitTypeAnnotation>,
  features: HashSet<EdnTag>,
) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(features),
  })))
}

pub(crate) fn check_examples_schema() -> Arc<CalcitTypeAnnotation> {
  // The generated runner prints a heading before each definition's examples.
  generated_zero_arg_fn_schema(
    Arc::new(CalcitTypeAnnotation::Unit),
    HashSet::from([EdnTag::from("io"), EdnTag::from("js-ffi"), EdnTag::from("state")]),
  )
}
