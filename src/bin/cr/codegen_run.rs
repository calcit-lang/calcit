use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use calcit::calcit::LocatedWarning;
use calcit::call_stack::CallStackList;
use calcit::cli_args::{CalcitCommand, EmitIrCommand, ToplevelCalcit};
use calcit::codegen::gen_ir::IrEmitOptions;
use calcit::{ProgramEntries, builtins, call_stack, codegen, codegen::COMPILE_ERRORS_FILE, program, runner};
use colored::Colorize;

use super::CODEGEN_STACK_SIZE;
use super::advisories::report_broad_type_errors;
use super::watch::ensure_host_running;

pub(crate) fn ir_emit_options(options: &EmitIrCommand) -> IrEmitOptions {
  IrEmitOptions {
    sources_only: options.sources_only,
  }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum CodegenTarget {
  Js,
  Ir(IrEmitOptions),
}

pub(crate) fn js_codegen_target(_subcommand: &Option<CalcitCommand>) -> CodegenTarget {
  CodegenTarget::Js
}

pub(crate) fn resolved_js_emit_path(cli_args: &ToplevelCalcit) -> &str {
  match &cli_args.subcommand {
    Some(CalcitCommand::EmitJs(options)) => options.emit_path.as_deref().unwrap_or(&cli_args.emit_path),
    Some(CalcitCommand::EmitIr(options)) => options.emit_path.as_deref().unwrap_or(&cli_args.emit_path),
    _ => cli_args.emit_path.as_str(),
  }
}

pub(crate) fn run_codegen_with_timeout(
  entries: &ProgramEntries,
  emit_path: &str,
  target: CodegenTarget,
  timeout_secs: u64,
  verbose: bool,
) -> Result<(), String> {
  let entries = entries.clone();
  let emit_path = emit_path.to_owned();
  let entry_type_slots = calcit::calcit::entry_type_slots();
  let (tx, rx) = channel();
  std::thread::Builder::new()
    .name("calcit-codegen".into())
    // Macro/type preprocessing follows transitive definition dependencies and
    // can be deeply recursive in real module graphs (for example UI ->
    // Markdown -> math parser helpers). Keep this above the ordinary Rust
    // thread default so the CLI returns diagnostics instead of aborting.
    .stack_size(CODEGEN_STACK_SIZE)
    .spawn(move || {
      calcit::runner::arm_stack_guard(CODEGEN_STACK_SIZE);
      calcit::calcit::install_entry_type_slots(entry_type_slots);
      let result = run_codegen(&entries, &emit_path, target, verbose);
      let _ = tx.send(result);
    })
    .map_err(|err| format!("failed to start codegen thread: {err}"))?;

  let started_at = Instant::now();
  let timeout = (timeout_secs > 0).then(|| Duration::from_secs(timeout_secs));
  loop {
    ensure_host_running("codegen")?;
    let wait = timeout
      .map(|limit| limit.saturating_sub(started_at.elapsed()).min(Duration::from_millis(40)))
      .unwrap_or(Duration::from_millis(40));
    if timeout.is_some() && wait.is_zero() {
      return Err(format!(
        "codegen timed out after {timeout_secs}s; re-run with --verbose or --timeout 0 for diagnosis"
      ));
    }
    match rx.recv_timeout(wait) {
      Ok(result) => return result,
      Err(RecvTimeoutError::Timeout) => {}
      Err(RecvTimeoutError::Disconnected) => return Err("codegen thread terminated without returning a result".into()),
    }
  }
}

pub(crate) fn run_codegen(entries: &ProgramEntries, emit_path: &str, target: CodegenTarget, verbose: bool) -> Result<(), String> {
  ensure_host_running("codegen")?;
  let started_time = Instant::now();
  let phase = |name: &str| {
    if verbose {
      eprintln!("[verbose] {name} (+{}ms)", started_time.elapsed().as_millis());
    }
  };
  phase("codegen started");

  if matches!(target, CodegenTarget::Ir(_)) {
    builtins::effects::modify_cli_running_mode(builtins::effects::CliRunningMode::Ir)?;
  } else {
    builtins::effects::modify_cli_running_mode(builtins::effects::CliRunningMode::Js)?;
  }

  let code_emit_path = Path::new(emit_path);
  fs::create_dir_all(code_emit_path).map_err(|e| format!("failed to prepare output directory {}: {e}", code_emit_path.display()))?;

  let js_file_path = code_emit_path.join(format!("{COMPILE_ERRORS_FILE}.mjs"));

  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);

  // preprocess to init
  phase("preprocessing init entry");
  match runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, check_warnings, &CallStackList::default()) {
    Ok(_) => (),
    Err(failure) => {
      eprintln!("\nfailed preprocessing, {failure}");
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;

      if let Err(write_error) = fs::write(
        &js_file_path,
        format!("export default \"Preprocessing failed:\\n{}\";", headline.trim().escape_default()),
      ) {
        return Err(format!(
          "{headline}; failed to write diagnostic artifact {}: {write_error}",
          js_file_path.display()
        ));
      }
      return Err(headline);
    }
  }
  ensure_host_running("codegen")?;

  // preprocess to reload
  phase("preprocessing reload entry");
  match runner::preprocess::ensure_ns_def_compiled(&entries.reload_ns, &entries.reload_def, check_warnings, &CallStackList::default()) {
    Ok(_) => (),
    Err(failure) => {
      eprintln!("\nfailed preprocessing, {failure}");
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
      return Err(headline);
    }
  }
  ensure_host_running("codegen")?;

  // `--no-proof-audit` skips the preflight, so the
  // blocking advisories still have to stop the emit here. They go into the
  // same diagnostic artifact as ordinary warnings, so neither hides the other.
  let (blocking, rest) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  for advisory in rest {
    runner::preprocess::push_advisory(advisory);
  }
  let warnings = check_warnings.borrow();
  if !warnings.is_empty() {
    let all = warnings.iter().cloned().chain(blocking).collect::<Vec<_>>();
    throw_on_js_warnings(&all, &js_file_path)?;
    unreachable!("non-empty warnings always block codegen");
  }
  if let Err(message) = report_broad_type_errors(blocking) {
    fs::write(&js_file_path, format!("export default \"{}\";", message.trim().escape_default()))
      .map_err(|e| format!("{message}; failed to write diagnostic artifact {}: {e}", js_file_path.display()))?;
    return Err(message);
  }

  // clear if there are no errors
  let no_error_code = String::from("export default null;");
  if !(js_file_path.exists()
    && fs::read_to_string(&js_file_path).map_err(|e| format!("failed to read diagnostic artifact {}: {e}", js_file_path.display()))?
      == no_error_code)
  {
    fs::write(&js_file_path, no_error_code)
      .map_err(|e| format!("failed to write diagnostic artifact {}: {e}", js_file_path.display()))?;
  }

  match target {
    CodegenTarget::Ir(ir_options) => {
      ensure_host_running("codegen")?;
      phase("emitting IR");
      match codegen::gen_ir::emit_ir(&entries.init_fn, &entries.reload_fn, emit_path, ir_options) {
        Ok(_) => (),
        Err(failure) => {
          call_stack::display_stack_with_docs(&failure, &CallStackList::default(), None, None)?;
          return Err(failure);
        }
      }
    }
    CodegenTarget::Js => {
      ensure_host_running("codegen")?;
      phase("lowering to Typed Core IR");
      let compiled = program::clone_reachable_compiled_program_snapshot()?;
      let typed_program = calcit::typed_ir::lower_compiled_program(&compiled, None).inspect_err(|failure| {
        let _ = fs::write(&js_file_path, format!("export default \"{}\";", failure.trim().escape_default()));
      })?;
      ensure_host_running("codegen")?;
      phase("emitting Typed Core IR JavaScript");
      let emit_options = codegen::typed_ir_codegen::TypedJsEmitOptions {
        reload_fn: Some(entries.reload_fn.to_string()),
        ..codegen::typed_ir_codegen::TypedJsEmitOptions::default()
      };
      let written = codegen::typed_ir_codegen::emit_typed_js_to_dir(
        &typed_program,
        &entries.init_ns,
        &entries.init_def,
        code_emit_path,
        &emit_options,
      )
      .map_err(|errors| {
        let message = format!(
          "typed-ir JS codegen failed ({} error(s)):\n  - {}",
          errors.len(),
          errors.join("\n  - ")
        );
        let _ = fs::write(&js_file_path, format!("export default \"{}\";", message.trim().escape_default()));
        message
      })?;
      for path in written {
        println!("emitted: {}", path.display());
      }
    }
  }
  let duration = Instant::now().duration_since(started_time);
  println!("{}", format!("took {}ms", duration.as_micros() as f64 / 1000.0).dimmed());
  Ok(())
}

fn throw_on_js_warnings(warnings: &[LocatedWarning], js_file_path: &Path) -> Result<(), String> {
  if !warnings.is_empty() {
    let mut content: String = String::from("");
    for warn in warnings {
      println!("{warn}");
      content = format!("{content}\n{warn}");
    }

    fs::write(js_file_path, format!("export default \"{}\";", content.trim().escape_default()))
      .map_err(|e| format!("failed to write diagnostic artifact {}: {e}", js_file_path.display()))?;
    Err(format!(
      "Found {} errors, codegen blocked. errors in {}.mjs",
      warnings.len(),
      COMPILE_ERRORS_FILE,
    ))
  } else {
    Ok(())
  }
}

pub(crate) fn throw_on_warnings(warnings: &[LocatedWarning]) -> Result<(), String> {
  if !warnings.is_empty() {
    let mut content: String = String::from("");
    for warn in warnings {
      println!("{warn}");
      content = format!("{content}\n{warn}");
    }

    Err(format!("Found {} errors in preprocessing, re-run blocked.", warnings.len()))
  } else {
    Ok(())
  }
}
