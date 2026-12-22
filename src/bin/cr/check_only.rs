use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

use calcit::calcit::{CalcitErr, LocatedWarning};
use calcit::call_stack::CallStackList;
use calcit::cli_args::ToplevelCalcit;
use calcit::{ProgramEntries, builtins, call_stack, codegen, codegen::COMPILE_ERRORS_FILE, program, runner, snapshot};
use calcit_cli::{analysis_cache, apply_strict_feature_policy_defaults};
use colored::Colorize;

use super::advisories::{
  print_open_family_summary, push_snapshot_level_advisories, reject_legacy_quoted_declarations, report_broad_type_errors,
};
use super::analyze::analysis_program_entries;
use super::snapshot_load::{merge_js_namespace_sources, register_project_js_namespace_sources};

pub(crate) fn run_incremental_check_only(cli_args: &ToplevelCalcit) -> Result<(), String> {
  if cli_args.strict_typed_ir || calcit::typed_ir_eval::native_typed_ir_mode_enabled() {
    return Err(
      "`--check-only --incremental` cannot be combined with `--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1`; run `calcit --check-only --strict-typed-ir` instead."
        .to_owned(),
    );
  }
  let (mut snapshot, input_cache, project_namespaces) =
    analysis_cache::load_snapshot_for_incremental_analysis(&cli_args.input, cli_args.entry.as_deref())?;
  input_cache.ensure_complete()?;
  apply_strict_feature_policy_defaults(&mut snapshot)?;
  let selected_entry = snapshot.active_entry()?.clone();
  let is_js_entry = selected_entry.mode == snapshot::SnapshotRunMode::Js
    || matches!(
      selected_entry.target,
      Some(snapshot::SnapshotTarget::Browser | snapshot::SnapshotTarget::Node)
    );
  let entries = analysis_program_entries(&snapshot, cli_args.init_fn.as_deref(), cli_args.reload_fn.as_deref())?;
  reject_legacy_quoted_declarations(&snapshot, &project_namespaces)?;
  // The cold check reports the same snapshot-level diagnostics as a plain
  // `--check-only`, so `--incremental` cannot pass a bare broad type (#2504).
  push_snapshot_level_advisories(&snapshot, &project_namespaces);
  let stats = analysis_cache::run_incremental_strict_check(&snapshot, &cli_args.input, &entries, input_cache, || {
    *program::PROGRAM_CODE_DATA.write().expect("open program data for strict check") = program::extract_program_data(&snapshot)?;
    program::register_program_source(&snapshot);
    let builtin_warnings = RefCell::new(Vec::new());
    runner::preprocess::ensure_ns_def_compiled(
      calcit::calcit::CORE_NS,
      calcit::calcit::BUILTIN_IMPLS_ENTRY,
      &builtin_warnings,
      &CallStackList::default(),
    )
    .map_err(|failure| failure.msg)?;
    if is_js_entry {
      configure_js_namespace_sources_for_incremental_check(&snapshot, &project_namespaces, &cli_args.input, &selected_entry.modules)?;
      run_js_check_only_if_eligible(&entries)
    } else {
      run_check_only(&entries)
    }
  })?;
  if stats.preprocessing_cached {
    // A warm cache skips compiling, but the snapshot-level diagnostics
    // queued above may come from definitions outside the cached closure.
    let (broad_type_errors, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
    report_broad_type_errors(broad_type_errors)?;
    if !advisories.is_empty() {
      eprintln!("\n{} ({} notes, the check still passes)", "Notes:".yellow(), advisories.len());
      LocatedWarning::print_list(&advisories);
    }
    eprintln!("{}", "Check-only mode: validating code...".dimmed());
    println!(
      "  {} {}",
      "✓".green(),
      format!("{} preprocessed (cached)", entries.init_fn).dimmed()
    );
    println!(
      "  {} {}",
      "✓".green(),
      format!("{} preprocessed (cached)", entries.reload_fn).dimmed()
    );
    println!("\n{}", "✓ Check passed (cached)".green().bold());
  }
  print_open_family_summary();
  print!("{}", stats.human_line());
  Ok(())
}

/// Check-only mode: preprocess init_fn and reload_fn to validate code without execution,
/// and run Typed Core IR + Core Lint verification when the entry closure is Static-Core-eligible.
pub(crate) fn run_check_only(entries: &ProgramEntries) -> Result<(), String> {
  run_check_only_with_output(entries, true)
}

pub(crate) fn run_check_only_with_output(entries: &ProgramEntries, emit_output: bool) -> Result<(), String> {
  let started_time = check_entries_before_banner(entries, emit_output, true)?;
  verify_static_core_entries_if_eligible(entries)?;
  if emit_output {
    print_check_passed_banner(started_time);
  }
  Ok(())
}

fn verify_static_core_entries_if_eligible(entries: &ProgramEntries) -> Result<(), String> {
  let mut roots: Vec<(&str, &str)> = vec![(&entries.init_ns, &entries.init_def)];
  if entries.reload_ns != entries.init_ns || entries.reload_def != entries.init_def {
    roots.push((&entries.reload_ns, &entries.reload_def));
  }
  calcit::typed_ir_eval::verify_static_core_entries_if_eligible(&roots).map_err(|err| err.headline())
}

/// Eval snippets and the public-definition preflight keep ordinary checking;
/// the default proof covers check-only, run, test and js (#2121).
pub(crate) fn run_check_only_without_proof(entries: &ProgramEntries, emit_output: bool) -> Result<(), String> {
  check_entries(entries, emit_output, false)
}

type EntryResults = (Result<(), CalcitErr>, Option<Result<(), CalcitErr>>);

pub(crate) fn compile_entries(entries: &ProgramEntries, check_warnings: &RefCell<Vec<LocatedWarning>>) -> EntryResults {
  let init_result =
    runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, check_warnings, &CallStackList::default());
  let reload_result = init_result.is_ok().then(|| {
    runner::preprocess::ensure_ns_def_compiled(&entries.reload_ns, &entries.reload_def, check_warnings, &CallStackList::default())
  });
  (init_result, reload_result)
}

fn entries_passed(
  init_result: &Result<(), CalcitErr>,
  reload_result: &Option<Result<(), CalcitErr>>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> bool {
  init_result.is_ok() && matches!(reload_result, Some(Ok(()))) && check_warnings.borrow().is_empty()
}

/// The default proof preflight before a native run or JS codegen. A JS
/// rejection also writes the build-error artifact, as a failed codegen does.
pub(crate) fn run_entry_proof_preflight(entries: &ProgramEntries, js_emit_path: Option<&str>) -> Result<(), String> {
  if js_emit_path.is_some() {
    builtins::effects::modify_cli_running_mode(builtins::effects::CliRunningMode::Js)?;
  }
  let preflight = if runner::preprocess::default_proof_enabled() {
    run_default_proof_preflight(entries)
  } else {
    run_blocking_advisory_preflight(entries)
  };
  preflight.inspect_err(|error| {
    if let Some(emit_path) = js_emit_path {
      let js_file_path = Path::new(emit_path).join(format!("{COMPILE_ERRORS_FILE}.mjs"));
      let written = fs::create_dir_all(emit_path).and_then(|_| {
        fs::write(
          &js_file_path,
          format!("export default \"Preprocessing failed:\\n{}\";", error.trim().escape_default()),
        )
      });
      if let Err(write_error) = written {
        eprintln!("failed to write diagnostic artifact {}: {write_error}", js_file_path.display());
      }
    }
  })
}

/// Native runs and JS codegen prove the entries before running or emitting
/// (#2121). When the single-pass proof compile succeeds cleanly without
/// inference divergence, the compiled definitions are committed so the
/// following run or codegen reuses them directly instead of compiling again.
/// An ordinary failure rolls back and is left to the run or codegen that
/// follows, which reports it as before (including JS build-error artifacts).
fn run_default_proof_preflight(entries: &ProgramEntries) -> Result<(), String> {
  let checkpoint = runner::preprocess::CompiledProgramCheckpointGuard::capture();
  let check_warnings = RefCell::new(vec![]);
  let outcome = runner::preprocess::run_default_proof_pass(&check_warnings, || compile_entries(entries, &check_warnings));
  let (proof_init, proof_reload) = outcome.result;
  if proof_init.is_ok() && matches!(proof_reload, Some(Ok(()))) && !outcome.had_raw_warnings {
    let (blocking, rest) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
    report_broad_type_errors(blocking)?;
    for advisory in rest {
      runner::preprocess::push_advisory(advisory);
    }
    checkpoint.commit();
    return Ok(());
  }

  let proof_warnings = std::mem::take(&mut *check_warnings.borrow_mut());
  drop(checkpoint);

  let ord_checkpoint = runner::preprocess::CompiledProgramCheckpointGuard::capture();
  let (ord_init, ord_reload) = compile_entries(entries, &check_warnings);
  if !entries_passed(&ord_init, &ord_reload, &check_warnings) {
    // A native run starts from `init_fn` alone, so once it compiles a bare
    // broad type must not slip through behind warnings or a failed
    // `reload_fn` (#2504).
    let (broad_type_errors, _) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
    if ord_init.is_ok() {
      report_broad_type_errors(broad_type_errors)?;
    }
    drop(ord_checkpoint);
    return Ok(());
  }

  let (blocking, rest) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  if proof_init.is_err() || !matches!(proof_reload, Some(Ok(()))) || !proof_warnings.is_empty() {
    drop(ord_checkpoint);
    *check_warnings.borrow_mut() = proof_warnings;
    return report_check_results(entries, proof_init, proof_reload, &check_warnings, blocking, vec![], false);
  }

  report_broad_type_errors(blocking)?;
  for advisory in rest {
    runner::preprocess::push_advisory(advisory);
  }
  ord_checkpoint.commit();
  Ok(())
}

/// With the proof audit off, the entries still have to clear the blocking
/// advisories (bare broad types, undeclared effects under an `:error`
/// policy, ...) before a native run, as type errors do (#2723). Ordinary
/// failures roll back and are left to the run, which reports them itself;
/// clean passes commit the compiled definitions for reuse.
fn run_blocking_advisory_preflight(entries: &ProgramEntries) -> Result<(), String> {
  let checkpoint = runner::preprocess::CompiledProgramCheckpointGuard::capture();
  let check_warnings = RefCell::new(vec![]);
  let (init_result, reload_result) = compile_entries(entries, &check_warnings);
  let (blocking, rest) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  // A native run compiles only `init_fn`, so warnings from `reload_fn`
  // must not hide its blocking advisories.
  if init_result.is_ok() {
    report_broad_type_errors(blocking)?;
  }
  if entries_passed(&init_result, &reload_result, &check_warnings) {
    for advisory in rest {
      runner::preprocess::push_advisory(advisory);
    }
    checkpoint.commit();
  }
  Ok(())
}

fn check_entries(entries: &ProgramEntries, emit_output: bool, prove: bool) -> Result<(), String> {
  let started_time = check_entries_before_banner(entries, emit_output, prove)?;
  if emit_output {
    print_check_passed_banner(started_time);
  }
  Ok(())
}

fn print_check_passed_banner(started_time: Instant) {
  let duration = Instant::now().duration_since(started_time);
  println!(
    "\n{} {}",
    "✓ Check passed".green().bold(),
    format!("({}ms)", duration.as_micros() as f64 / 1000.0).dimmed()
  );
}

pub(crate) fn run_strict_typed_ir_check_only(entries: &ProgramEntries) -> Result<(), String> {
  let started_time = check_entries_before_banner(entries, true, true)?;
  calcit::typed_ir_eval::lower_and_verify_native_entry(&entries.init_ns, &entries.init_def).map_err(|err| err.headline())?;
  if entries.reload_ns != entries.init_ns || entries.reload_def != entries.init_def {
    calcit::typed_ir_eval::lower_and_verify_native_entry(&entries.reload_ns, &entries.reload_def).map_err(|err| err.headline())?;
  }
  print_check_passed_banner(started_time);
  Ok(())
}

pub(crate) fn run_js_check_only(entries: &ProgramEntries) -> Result<(), String> {
  builtins::effects::modify_cli_running_mode(builtins::effects::CliRunningMode::Js)?;
  let started_time = check_entries_before_banner(entries, true, true)?;
  validate_typed_js_check_only(entries)?;
  print_check_passed_banner(started_time);
  Ok(())
}

/// Install JS FFI namespace-source owners for `--check-only --incremental` cold runs so
/// `:js {:file ...}` bindings resolve relative to their project or dependency root even when
/// invoked outside that directory.
pub(crate) fn configure_js_namespace_sources_for_incremental_check(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  snapshot_file: &str,
  module_paths: &[String],
) -> Result<(), String> {
  let base_dir = Path::new(snapshot_file).parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit::project_module_folder(base_dir);
  let effective_modules = calcit::resolve_effective_module_paths(module_paths, base_dir, &module_folder, false)?;
  let mut js_namespace_sources: HashMap<String, calcit::JsNamespaceSource> = HashMap::new();
  for module_path in &effective_modules {
    let loaded = calcit::load_module_with_sources(module_path, base_dir, &module_folder)?;
    merge_js_namespace_sources(&mut js_namespace_sources, loaded.namespace_sources)?;
  }
  register_project_js_namespace_sources(&mut js_namespace_sources, snapshot, project_namespaces, base_dir)?;
  codegen::emit_js::configure_js_namespace_sources(js_namespace_sources)
}

/// Target-aware `--check-only` for JS-configured entries (`:mode :js` or `:target :browser`/`:node`):
/// runs Typed Core JS + Core Lint verification whenever the reachable closure is free of
/// intentional open/dynamic constructs, catching CoreLint and JS codegen errors directly in
/// `--check-only` without breaking legacy open-dynamic snapshots.
pub(crate) fn run_js_check_only_if_eligible(entries: &ProgramEntries) -> Result<(), String> {
  let started_time = check_entries_before_banner(entries, true, true)?;
  validate_typed_js_check_only_if_eligible(entries)?;
  print_check_passed_banner(started_time);
  Ok(())
}

fn validate_typed_js_check_only_if_eligible(entries: &ProgramEntries) -> Result<(), String> {
  let Ok(compiled) = program::clone_entry_compiled_program_snapshot() else {
    return Ok(());
  };
  let Ok(typed_program) = calcit::typed_ir::lower_compiled_program(&compiled, None) else {
    return Ok(());
  };
  let mut entry_roots: Vec<(&str, &str)> = vec![(&entries.init_ns, &entries.init_def)];
  if entries.reload_ns != entries.init_ns || entries.reload_def != entries.init_def {
    entry_roots.push((&entries.reload_ns, &entries.reload_def));
  }
  let reachable = calcit::typed_ir::collect_reachable_typed_defs(&typed_program, &entry_roots);
  if reachable.is_empty() {
    return Ok(());
  }
  let reachable_program = calcit::typed_ir::slice_reachable_typed_program(&typed_program, &reachable, false);
  let js_audit = calcit::typed_ir::audit_typed_js_target_ir(&reachable_program);
  if !js_audit.is_clean_static_core()
    || calcit::typed_ir_eval::program_has_dynamic_type_defs(&reachable_program)
    || calcit::typed_ir_eval::program_has_unresolved_type_slot(&reachable_program)
    || calcit::typed_ir_eval::program_has_open_family_type(&reachable_program)
  {
    return Ok(());
  }
  let emit_options = codegen::typed_ir_codegen::TypedJsEmitOptions {
    reload_fn: Some(entries.reload_fn.to_string()),
    ..codegen::typed_ir_codegen::TypedJsEmitOptions::default()
  };
  codegen::typed_ir_codegen::check_typed_js_emission(&typed_program, &entries.init_ns, &entries.init_def, &emit_options).map_err(
    |errors| {
      format!(
        "JavaScript target check failed ({} error(s)):\n  - {}",
        errors.len(),
        errors.join("\n  - ")
      )
    },
  )
}

fn check_entries_before_banner(entries: &ProgramEntries, emit_output: bool, prove: bool) -> Result<Instant, String> {
  let started_time = Instant::now();
  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);

  if emit_output {
    eprintln!("{}", "Check-only mode: validating code...".dimmed());
  }

  let (init_result, reload_result, broad_type_errors, advisories) = if prove && runner::preprocess::default_proof_enabled() {
    // Optimistically run the proof-enabled pass once. When it passes with no
    // raw warnings and no proof-only inference divergence, its compiled output
    // and diagnostics match running ordinary + proof audit back-to-back.
    // Otherwise roll back and run the ordinary pass so ordinary rejections
    // retain precedence (#2121).
    let checkpoint = runner::preprocess::CompiledProgramCheckpointGuard::capture();
    let outcome = runner::preprocess::run_default_proof_pass(check_warnings, || compile_entries(entries, check_warnings));
    let (proof_init, proof_reload) = outcome.result;
    if proof_init.is_ok() && matches!(proof_reload, Some(Ok(()))) && !outcome.had_raw_warnings {
      checkpoint.commit();
      let (broad_type_errors, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
      (proof_init, proof_reload, broad_type_errors, advisories)
    } else {
      let proof_warnings = std::mem::take(&mut *check_warnings.borrow_mut());
      drop(checkpoint);
      let (ord_init, ord_reload) = compile_entries(entries, check_warnings);
      let (broad_type_errors, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
      if entries_passed(&ord_init, &ord_reload, check_warnings) {
        if proof_init.is_ok() && matches!(proof_reload, Some(Ok(()))) && proof_warnings.is_empty() {
          (ord_init, ord_reload, broad_type_errors, advisories)
        } else {
          *check_warnings.borrow_mut() = proof_warnings;
          (proof_init, proof_reload, broad_type_errors, advisories)
        }
      } else {
        (ord_init, ord_reload, broad_type_errors, advisories)
      }
    }
  } else {
    let (init_result, reload_result) = compile_entries(entries, check_warnings);
    let (broad_type_errors, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
    (init_result, reload_result, broad_type_errors, advisories)
  };

  report_check_results(
    entries,
    init_result,
    reload_result,
    check_warnings,
    broad_type_errors,
    advisories,
    emit_output,
  )?;

  Ok(started_time)
}

fn report_check_results(
  entries: &ProgramEntries,
  init_result: Result<(), CalcitErr>,
  reload_result: Option<Result<(), CalcitErr>>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  broad_type_errors: Vec<LocatedWarning>,
  advisories: Vec<LocatedWarning>,
  emit_output: bool,
) -> Result<(), String> {
  // preprocess init_fn
  match init_result {
    Ok(_) => {
      if emit_output {
        println!("  {} {}", "✓".green(), format!("{} preprocessed", entries.init_fn).dimmed());
      }
    }
    Err(failure) => {
      eprintln!("\n{} preprocessing init_fn", "✗".red());
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
      return Err(headline);
    }
  }

  // preprocess reload_fn
  match reload_result.expect("reload_fn is checked once init_fn passes") {
    Ok(_) => {
      if emit_output {
        println!("  {} {}", "✓".green(), format!("{} preprocessed", entries.reload_fn).dimmed());
      }
    }
    Err(failure) => {
      eprintln!("\n{} preprocessing reload_fn", "✗".red());
      let headline = failure.headline();
      call_stack::display_stack_with_docs(&headline, &failure.stack, failure.location.as_ref(), failure.hint.as_deref())?;
      return Err(headline);
    }
  }

  // Report warnings
  let warnings = check_warnings.borrow();
  if !warnings.is_empty() {
    eprintln!("\n{} ({} errors)", "Errors:".red(), warnings.len());
    LocatedWarning::print_list(&warnings);
    let warning_summary = format!("Found {} errors during preprocessing", warnings.len());
    // Blocking errors are printed too, so warnings do not hide them.
    if let Err(errors) = report_broad_type_errors(broad_type_errors) {
      return Err(format!("{errors}; {warning_summary}"));
    }
    return Err(warning_summary);
  }

  report_broad_type_errors(broad_type_errors)?;

  // Advisories never fail the check; they only point at calls that still work.
  if emit_output && !advisories.is_empty() {
    eprintln!("\n{} ({} notes, the check still passes)", "Notes:".yellow(), advisories.len());
    LocatedWarning::print_list(&advisories);
  }

  Ok(())
}

fn validate_typed_js_check_only(entries: &ProgramEntries) -> Result<(), String> {
  let compiled = program::clone_entry_compiled_program_snapshot()?;
  let typed_program = calcit::typed_ir::lower_compiled_program(&compiled, None)?;
  let emit_options = codegen::typed_ir_codegen::TypedJsEmitOptions {
    reload_fn: Some(entries.reload_fn.to_string()),
    ..codegen::typed_ir_codegen::TypedJsEmitOptions::default()
  };
  codegen::typed_ir_codegen::check_typed_js_emission(&typed_program, &entries.init_ns, &entries.init_def, &emit_options).map_err(
    |errors| {
      format!(
        "JavaScript target check failed ({} error(s)):\n  - {}",
        errors.len(),
        errors.join("\n  - ")
      )
    },
  )
}
