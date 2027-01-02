use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsString;
use std::time::Instant;

use argh::FromArgs;
use calcit::calcit::LocatedWarning;
use calcit::call_stack::CallStackList;
use calcit::cli_args::{AnalyzeSubcommand, CalcitCommand, ToplevelCalcit};
use calcit::{ProgramEntries, builtins, call_stack, cli_args, codegen, program, runner, snapshot};
#[cfg(not(target_arch = "wasm32"))]
use calcit_cli::injection;
use calcit_cli::{analysis_cache, attach_missing_core_namespaces, cli_handlers, strict_check, verification};
use cli_handlers::AnalyzeView;
use colored::Colorize;

use super::CLI_STACK_SIZE;
use super::advisories::{print_open_family_summary, push_snapshot_level_advisories, reject_legacy_quoted_declarations};
use super::analyze::{run_call_graph, run_count_calls, run_dynamic_methods, run_effects_graph, run_public_check, run_weak_types};
use super::check_only::{
  run_check_only, run_check_only_without_proof, run_entry_proof_preflight, run_incremental_check_only, run_js_check_only,
  run_js_check_only_if_eligible, run_strict_typed_ir_check_only,
};
use super::codegen_run::{CodegenTarget, ir_emit_options, js_codegen_target, resolved_js_emit_path, run_codegen_with_timeout};
use super::embedded_docs;
use super::examples::run_check_examples;
use super::snapshot_load::load_program_snapshot;
use super::standalone::try_run_standalone_command;
use super::test_runner::run_tests;
use super::watch::{should_emit_js, watch_files};

fn normalize_js_check_only_flags(cli_args: &mut ToplevelCalcit) -> Result<(), String> {
  let Some(CalcitCommand::EmitJs(js_opts)) = &cli_args.subcommand else {
    return Ok(());
  };
  let effective_check_only = cli_args.check_only || js_opts.check_only;
  let has_check_only_subflags = js_opts.keep_going
    || js_opts.all_defs
    || js_opts.summary_only
    || js_opts.failures_only
    || js_opts.root_cause_only
    || js_opts.include_schemas
    || js_opts.include_tests
    || js_opts.format.is_some();
  if has_check_only_subflags && !effective_check_only {
    return Err(
      "`calcit js` diagnostic flags (`--all-defs`, `--keep-going`, `--summary-only`, `--failures-only`, `--root-cause-only`, `--include-schemas`, `--include-tests`, `--format`) require `--check-only`."
        .to_owned(),
    );
  }
  if effective_check_only {
    cli_args.check_only = true;
    cli_args.keep_going |= js_opts.keep_going;
    cli_args.all_defs |= js_opts.all_defs;
    cli_args.summary_only |= js_opts.summary_only;
    cli_args.failures_only |= js_opts.failures_only;
    cli_args.root_cause_only |= js_opts.root_cause_only;
    cli_args.include_schemas |= js_opts.include_schemas;
    cli_args.include_tests |= js_opts.include_tests;
    if let Some(format) = &js_opts.format {
      cli_args.format = format.clone();
    }
  }
  Ok(())
}

fn normalize_test_entry_flag(cli_args: &mut ToplevelCalcit) -> Result<(), String> {
  let Some(CalcitCommand::Test(test_opts)) = &mut cli_args.subcommand else {
    return Ok(());
  };
  match (cli_args.entry.as_deref(), test_opts.entry.as_deref()) {
    (Some(top), Some(sub)) if top != sub => Err(format!("Conflicting `--entry` values: top-level `{top}` and `test --entry {sub}`.")),
    (None, Some(sub)) => {
      cli_args.entry = Some(sub.to_owned());
      Ok(())
    }
    (Some(top), None) => {
      test_opts.entry = Some(top.to_owned());
      Ok(())
    }
    _ => Ok(()),
  }
}

fn validate_cli_flags(cli_args: &ToplevelCalcit) -> Result<(bool, bool), String> {
  let allows_direct_check_only = matches!(&cli_args.subcommand, None | Some(CalcitCommand::EmitJs(_)));
  if cli_args.keep_going && !cli_args.check_only {
    return Err("`--keep-going` requires `--check-only`.".to_owned());
  }
  if cli_args.all_defs && (!cli_args.check_only || !allows_direct_check_only) {
    return Err("`--all-defs` is only available with `--check-only` (or `js --check-only`).".to_owned());
  }
  if cli_args.all_defs && cli_args.incremental {
    return Err(
      "`--check-only --all-defs` does not support `--incremental`; the all-definitions scope is always checked cold.".to_owned(),
    );
  }
  // all-defs reports per definition, so it always uses the structured keep-going pass
  let keep_going = cli_args.keep_going || cli_args.all_defs;
  if cli_args.incremental && (!cli_args.check_only || cli_args.subcommand.is_some()) {
    return Err("Top-level `--incremental` is only available with direct `--check-only`.".to_owned());
  }
  if cli_args.incremental && cli_args.keep_going {
    return Err(
      "`--check-only --incremental` does not support `--keep-going`; use the uncached structured diagnostic pass.".to_owned(),
    );
  }
  // `--check-only --ns` checks every definition of the selected public namespaces.
  let public_check_scope = !cli_args.ns.is_empty();
  if public_check_scope && (!cli_args.check_only || cli_args.subcommand.is_some()) {
    return Err("Top-level `--ns` is only available with direct `--check-only`.".to_owned());
  }
  if cli_args.deps && !public_check_scope {
    return Err("Top-level `--deps` requires `--check-only --ns <ns>`.".to_owned());
  }
  if cli_args.summary_only && !public_check_scope && !keep_going {
    return Err(
      "Top-level `--summary-only` requires `--check-only --ns <ns>`, `--check-only --keep-going`, or `--check-only --all-defs`."
        .to_owned(),
    );
  }
  if cli_args.failures_only
    && (!cli_args.check_only || !cli_args.summary_only || !keep_going || public_check_scope || !allows_direct_check_only)
  {
    return Err("`--failures-only` requires `--check-only --summary-only` with `--all-defs` or `--keep-going`.".to_owned());
  }
  if cli_args.root_cause_only && (!cli_args.check_only || !keep_going || public_check_scope || !allows_direct_check_only) {
    return Err("`--root-cause-only` requires `--check-only` with `--all-defs` or `--keep-going`.".to_owned());
  }
  if cli_args.include_schemas && (!cli_args.check_only || !keep_going || public_check_scope || !allows_direct_check_only) {
    return Err("`--include-schemas` requires `--check-only` with `--all-defs` or `--keep-going`.".to_owned());
  }
  if cli_args.include_tests && (!cli_args.check_only || !allows_direct_check_only) {
    return Err("`--include-tests` is only available with `--check-only` (or `js --check-only`).".to_owned());
  }
  if cli_args.include_tests && cli_args.incremental {
    return Err("`--check-only --include-tests` does not support `--incremental`; attached test checking always runs cold.".to_owned());
  }
  if cli_args.include_tests && public_check_scope {
    return Err(
      "`--include-tests` is not supported with `--check-only --ns`; use `--check-only --include-tests` or `--check-only --all-defs --include-tests`."
        .to_owned(),
    );
  }
  if public_check_scope && (keep_going || cli_args.incremental) {
    return Err(
      "`--check-only --ns` checks the selected namespaces cold and reports every definition; drop `--keep-going`, `--all-defs`, and `--incremental`."
        .to_owned(),
    );
  }
  if cli_args.static_core && (!cli_args.check_only || cli_args.subcommand.is_some()) {
    return Err("Top-level `--static-core` is only available with direct `--check-only`.".to_owned());
  }
  if cli_args.static_core && cli_args.incremental {
    return Err(
      "`--check-only --static-core` does not support `--incremental`; portable Static Core checking always runs cold.".to_owned(),
    );
  }
  if cli_args.format != "human" && !(cli_args.check_only && (keep_going || public_check_scope)) {
    return Err(
      "Top-level `--format` is only available with `--check-only --keep-going` or `--check-only --ns`; for a subcommand, put `--format` after the subcommand (for example `calcit query def <target> --format edn`)."
        .to_owned(),
    );
  }
  Ok((keep_going, public_check_scope))
}

#[allow(clippy::too_many_arguments)]
fn run_loaded_task(
  cli_args: &ToplevelCalcit,
  analyze_view: &Option<AnalyzeView>,
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  entries: &ProgramEntries,
  check_only: bool,
  public_check_scope: bool,
  is_eval_mode: bool,
  use_configured_js_mode: bool,
  selected_entry_target: Option<snapshot::SnapshotTarget>,
  js_emit_path: &str,
  eval_once: &mut bool,
) -> Result<(), String> {
  if check_only && public_check_scope {
    if calcit::typed_ir_eval::native_typed_ir_mode_enabled() {
      return Err(
        "`--check-only --ns` cannot be combined with `--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1`; use `calcit --check-only --strict-typed-ir` for entry verification or `calcit analyze typed-ir --strict --ns <ns>` for namespace-wide Typed Core verification."
          .to_owned(),
      );
    }
    let options = cli_args::CheckPublicCommand {
      ns: cli_args.ns.clone(),
      format: cli_args.format.clone(),
      deps: cli_args.deps,
      summary_only: cli_args.summary_only,
      static_core: cli_args.static_core,
    };
    run_public_check(&options, snapshot, project_namespaces)
  } else if check_only {
    if cli_args.keep_going || cli_args.all_defs {
      if calcit::typed_ir_eval::native_typed_ir_mode_enabled() {
        return Err(
          "`--check-only --keep-going` / `--all-defs` cannot be combined with `--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1`; use `calcit --check-only --strict-typed-ir` or `calcit analyze typed-ir --strict`."
            .to_owned(),
        );
      }
      let all_defs_scope = cli_args
        .all_defs
        .then(|| strict_check::AllDefsScope::from_snapshot(snapshot, project_namespaces, entries))
        .transpose()?;
      let attached_tests_scope = cli_args.include_tests.then_some((snapshot, project_namespaces));
      strict_check::run(
        entries,
        &cli_args.format,
        all_defs_scope.as_ref(),
        cli_args.summary_only,
        cli_args.failures_only,
        cli_args.root_cause_only,
        cli_args.include_schemas,
        attached_tests_scope,
      )
    } else {
      let check_result = if matches!(&cli_args.subcommand, Some(CalcitCommand::EmitJs(_))) {
        run_js_check_only(entries)
      } else if cli_args.static_core || calcit::typed_ir_eval::native_typed_ir_mode_enabled() {
        run_strict_typed_ir_check_only(entries)
      } else if use_configured_js_mode
        || matches!(
          selected_entry_target,
          Some(snapshot::SnapshotTarget::Browser | snapshot::SnapshotTarget::Node)
        )
      {
        run_js_check_only_if_eligible(entries)
      } else {
        // Only the plain check-only report carries the open-type summary.
        run_check_only(entries)
      };
      check_result?;
      if cli_args.include_tests {
        strict_check::check_attached_tests_plain(snapshot, project_namespaces, entries, true)?;
      }
      print_open_family_summary();
      Ok(())
    }
  } else if let Some(CalcitCommand::Fix(fix_options)) = &cli_args.subcommand {
    *eval_once = true;
    cli_handlers::handle_fix_command(fix_options, snapshot, project_namespaces, &cli_args.input)
  } else if let Some(CalcitCommand::Test(test_options)) = &cli_args.subcommand {
    *eval_once = true;
    run_tests(test_options, snapshot, project_namespaces)
  } else if use_configured_js_mode || matches!(&cli_args.subcommand, Some(CalcitCommand::EmitJs(_))) {
    let watch = match &cli_args.subcommand {
      Some(CalcitCommand::EmitJs(options)) => options.watch,
      _ => cli_args.watch,
    };
    if !watch {
      // `calcit js` defaults to once mode; use --watch/-w to keep watching
      *eval_once = true;
    }
    run_codegen_with_timeout(
      entries,
      js_emit_path,
      js_codegen_target(&cli_args.subcommand),
      cli_args.timeout,
      cli_args.verbose,
    )
  } else if let Some(CalcitCommand::EmitIr(ir_options)) = &cli_args.subcommand {
    if !ir_options.watch {
      // `calcit ir` defaults to once mode; use --watch/-w to keep watching
      *eval_once = true;
    }
    run_codegen_with_timeout(
      entries,
      js_emit_path,
      CodegenTarget::Ir(ir_emit_options(ir_options)),
      cli_args.timeout,
      cli_args.verbose,
    )
  } else if let Some(view) = analyze_view
    .as_ref()
    .filter(|_| matches!(&cli_args.subcommand, Some(CalcitCommand::Analyze(_))))
  {
    *eval_once = true;
    match view {
      AnalyzeView::CountCalls(count_call_options) => run_count_calls(entries, count_call_options),
      AnalyzeView::EffectsGraph(effects_graph_options) => run_effects_graph(entries, effects_graph_options),
      AnalyzeView::DynamicMethods(options) => {
        run_dynamic_methods(options, entries, snapshot, project_namespaces, &cli_args.input, None)
      }
      AnalyzeView::CallGraphDiff(_) | AnalyzeView::DeprecatedCalls(_) | AnalyzeView::Coverage(_) => {
        unreachable!("call-graph --diff and weak-types --only deprecated-call|coverage return before the snapshot loads")
      }
    }
  } else if let Some(CalcitCommand::Analyze(analyze_cmd)) = &cli_args.subcommand {
    *eval_once = true;
    match &analyze_cmd.subcommand {
      AnalyzeSubcommand::CallGraph(call_graph_options) => run_call_graph(entries, call_graph_options, snapshot),
      AnalyzeSubcommand::ProgramDiff(diff_options) => cli_handlers::handle_program_diff_command(diff_options, &cli_args.input),
      AnalyzeSubcommand::ApiDiff(api_diff_options) => cli_handlers::handle_api_diff_command(api_diff_options, &cli_args.input),
      AnalyzeSubcommand::CheckExamples(check_options) => run_check_examples(
        &check_options.ns,
        check_options.definition.as_deref(),
        check_options.js,
        &cli_args.emit_path,
        snapshot,
      ),
      AnalyzeSubcommand::WeakTypes(weak_type_options) => run_weak_types(
        weak_type_options,
        snapshot,
        &cli_args.input,
        weak_type_options
          .incremental
          .then(|| analysis_cache::InputCacheStats::bypassed("schema-evidence-requires-preprocessing")),
      ),
      AnalyzeSubcommand::Verify(options) => verification::run(options, &cli_args.input),
      AnalyzeSubcommand::TypedIr(options) => calcit_cli::typed_ir_audit::run_with_js_inspector(
        options,
        snapshot,
        project_namespaces,
        Some(&|prog, ns, def| {
          calcit::codegen::typed_ir_codegen::inspect_typed_js_def(prog, ns, def).map(|insp| {
            calcit_cli::typed_ir_audit::JsDefInspectionView {
              ns: insp.ns,
              def: insp.def,
              js_ident: insp.js_ident,
              optimizations: insp.optimizations,
              js_code: insp.js_code,
            }
          })
        }),
      ),
    }
  } else {
    if !cli_args.watch {
      // direct run defaults to once mode; use --watch/-w to keep watching
      *eval_once = true;
    }
    let started_time = Instant::now();

    calcit::run_program_with_docs(entries.init_ns.to_owned(), entries.init_def.to_owned(), &[])
      .map_err(|e| {
        LocatedWarning::print_list(&e.warnings);
        e.msg
      })
      .map(|v| {
        let duration = Instant::now().duration_since(started_time);
        let timing = format!("took {}ms: ", duration.as_micros() as f64 / 1000.0);
        if is_eval_mode {
          // eval explicitly queries a value; preserve its existing result output.
          println!("{}{}", timing.dimmed(), v);
        } else if !calcit::quiet_tool_output() {
          eprintln!("{}{}", timing.dimmed(), v);
        }
      })
  }
}

fn is_toplevel_value_option(arg: &str) -> bool {
  matches!(
    arg,
    "--ns"
      | "--format"
      | "--emit-path"
      | "--init-fn"
      | "--reload-fn"
      | "--entry"
      | "--watch-dir"
      | "--timeout"
      | "--tips-level"
      | "--cursor-after"
      | "--core-metadata"
  )
}

fn resolve_core_snapshot_load_options(cli_args: &ToplevelCalcit) -> calcit_core::CoreSnapshotLoadOptions {
  use calcit::cli_args::CoreMetadataMode;
  use calcit_core::CoreSnapshotLoadOptions;

  match cli_args.core_metadata {
    CoreMetadataMode::None => CoreSnapshotLoadOptions::runtime_only(),
    CoreMetadataMode::Docs => CoreSnapshotLoadOptions::with_docs(),
    CoreMetadataMode::Tests => CoreSnapshotLoadOptions::with_tests(),
    CoreMetadataMode::Full => CoreSnapshotLoadOptions::full(),
    CoreMetadataMode::Auto => {
      if cli_args.check_only {
        return CoreSnapshotLoadOptions::runtime_only();
      }
      match &cli_args.subcommand {
        Some(CalcitCommand::Query(_)) | Some(CalcitCommand::Docs(_)) => CoreSnapshotLoadOptions::full(),
        Some(CalcitCommand::Analyze(analyze_cmd)) if matches!(analyze_cmd.subcommand, AnalyzeSubcommand::CheckExamples(_)) => {
          CoreSnapshotLoadOptions::full()
        }
        Some(CalcitCommand::EmitIr(ir_opts)) if ir_opts.sources_only => CoreSnapshotLoadOptions::full(),
        Some(CalcitCommand::Test(_)) => {
          let input_is_core =
            std::path::Path::new(&cli_args.input).file_name().and_then(|name| name.to_str()) == Some("calcit-core.cirru");
          if input_is_core {
            CoreSnapshotLoadOptions::full()
          } else {
            CoreSnapshotLoadOptions::with_tests()
          }
        }
        _ => CoreSnapshotLoadOptions::runtime_only(),
      }
    }
  }
}

fn is_known_subcommand(arg: &str) -> bool {
  matches!(
    arg,
    "js"
      | "wasm"
      | "wasi"
      | "ir"
      | "eval"
      | "test"
      | "fix"
      | "analyze"
      | "query"
      | "docs"
      | "cirru"
      | "edit"
      | "tree"
      | "cursor"
      | "config"
      | "ffi"
      | "init"
  )
}

/// Split process `argv[1..]` into `(calcit_args, script_args_override)`.
///
/// - When `--script` appears in top-level options, scanning stops at the first
///   positional `<input>` file path; all arguments after `<input>` are returned
///   verbatim in `Some(script_args)` without being parsed by `argh`.
/// - When `--` appears in top-level direct-run position before any subcommand,
///   everything before `--` is parsed by `argh` and everything after `--` is
///   returned verbatim in `Some(script_args)`.
/// - Otherwise, returns `(args, None)` so `get-args` keeps its default
///   `std::env::args_os()` behavior and subcommand `--` separators remain intact.
pub(crate) fn split_cli_and_script_args(args: &[OsString]) -> (Vec<OsString>, Option<Vec<OsString>>) {
  let mut script_mode = false;
  let mut seen_input = false;
  let mut expect_value = false;

  for (idx, arg) in args.iter().enumerate() {
    let text = arg.to_str();
    if expect_value {
      expect_value = false;
      continue;
    }
    if text == Some("--") {
      if script_mode && !seen_input {
        if idx + 1 < args.len() {
          return (args[..=idx + 1].to_vec(), Some(args[idx + 2..].to_vec()));
        }
        return (args[..idx].to_vec(), Some(Vec::new()));
      }
      return (args[..idx].to_vec(), Some(args[idx + 1..].to_vec()));
    }
    if text == Some("--script") {
      script_mode = true;
      continue;
    }
    if text.is_some_and(is_toplevel_value_option) {
      expect_value = true;
      continue;
    }
    if text.is_some_and(|value| value.starts_with('-')) {
      continue;
    }
    if script_mode {
      return (args[..=idx].to_vec(), Some(args[idx + 1..].to_vec()));
    }
    if text.is_some_and(is_known_subcommand) {
      return (args.to_vec(), None);
    }
    if !seen_input {
      seen_input = true;
    }
  }

  if script_mode {
    (args.to_vec(), Some(Vec::new()))
  } else {
    (args.to_vec(), None)
  }
}

fn parse_toplevel_args(program_name: &str, calcit_args: &[OsString]) -> Result<ToplevelCalcit, String> {
  let arg_strings = calcit_args
    .iter()
    .map(|arg| {
      arg
        .to_str()
        .ok_or_else(|| format!("Invalid utf8 CLI argument: {}", arg.to_string_lossy()))
    })
    .collect::<Result<Vec<_>, _>>()?;
  match ToplevelCalcit::from_args(&[program_name], &arg_strings) {
    Ok(parsed) => Ok(parsed),
    Err(early_exit) => {
      if early_exit.status.is_ok() {
        print!("{}", early_exit.output);
        std::process::exit(0);
      } else {
        eprint!("{}", early_exit.output);
        std::process::exit(1);
      }
    }
  }
}

pub(crate) fn run_cli() -> Result<(), String> {
  calcit_cli::set_embedded_agents_doc(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/CalcitAgent.md")));
  calcit_cli::set_embedded_guide_docs(embedded_docs::EMBEDDED_DOCS);
  // deep non-tail recursion should surface as a Calcit error, not a native stack overflow abort
  calcit::runner::arm_stack_guard(CLI_STACK_SIZE);
  // `args_os` never panics; non-UTF-8 Calcit flags are reported cleanly below,
  // while script arguments after `--script <input>` or `--` preserve raw OsStrings for `get-args`.
  let raw_os_args: Vec<OsString> = std::env::args_os().collect();
  let program_name = raw_os_args
    .first()
    .map(|arg| arg.to_string_lossy().into_owned())
    .unwrap_or_else(|| "calcit".to_owned());
  let (calcit_os_args, script_args) = split_cli_and_script_args(raw_os_args.get(1..).unwrap_or(&[]));
  let mut raw_args = Vec::with_capacity(calcit_os_args.len() + 1);
  raw_args.push(program_name.clone());
  raw_args.extend(calcit_os_args.iter().map(|arg| arg.to_string_lossy().into_owned()));
  if let Some(error) = cli_handlers::removed_command_error(&raw_args) {
    return Err(error);
  }
  let mut cli_args = parse_toplevel_args(&program_name, &calcit_os_args)?;
  builtins::effects::set_cli_args_override(script_args);
  let active_input = match &cli_args.subcommand {
    Some(CalcitCommand::EmitWasm(command)) => command.input.as_deref().unwrap_or(&cli_args.input),
    Some(CalcitCommand::EmitWasi(command)) => command.input.as_deref().unwrap_or(&cli_args.input),
    Some(CalcitCommand::Init(command)) => command.output.as_deref().unwrap_or(&cli_args.input),
    _ => &cli_args.input,
  };
  if !(cli_args.quiet || cli_args.script) {
    cli_handlers::warn_on_global_temp_snapshot_path(active_input);
  }
  calcit::project_state::set_active_project_directory_from_snapshot(active_input);

  cli_handlers::set_cursor_after_mode(&cli_args.cursor_after)?;

  if cli_args.version {
    println!("{}", cli_args::CALCIT_VERSION);
    return Ok(());
  }

  if let Some(level) = cli_args.tips_level.as_deref() {
    cli_handlers::set_tips_level(level)?;
  }

  if cli_args.tips {
    cli_handlers::set_tips_level("full")?;
  }

  // `CALCIT_PROOF_AUDIT=0` is the same switch for a whole run of fixture
  // programs, such as the repository's check-all in CI.
  let proof_audit_env_off = std::env::var("CALCIT_PROOF_AUDIT").is_ok_and(|value| value == "0");
  runner::preprocess::set_default_proof_audit(!(cli_args.no_proof_audit || proof_audit_env_off));
  let deny_migration_env = std::env::var("CALCIT_DENY_MIGRATION_WARNINGS").is_ok_and(|value| value == "1");
  runner::preprocess::set_deny_migration_warnings(cli_args.deny_migration_warnings || deny_migration_env);

  normalize_js_check_only_flags(&mut cli_args)?;
  normalize_test_entry_flag(&mut cli_args)?;
  let (keep_going, public_check_scope) = validate_cli_flags(&cli_args)?;

  // Query/analyze commands may run preprocessing before the normal program-loading path.
  // Strict diagnostics are always on; `--strict-types` only restates them.
  let quiet_mode = cli_args.quiet || cli_args.script;
  runner::preprocess::set_strict_types(true);
  runner::preprocess::set_verbose_preprocess(cli_args.verbose && !quiet_mode);
  cli_handlers::set_verbose_mutation_output(cli_args.verbose && !quiet_mode);
  let verbose_env = std::env::var("CALCIT_VERBOSE").is_ok_and(|value| value == "1");
  calcit::set_verbose_tool_output(cli_args.verbose || verbose_env);
  let _macro_metrics_report = runner::macro_metrics::ReportOnDrop::new(cli_args.macro_metrics);
  #[cfg(not(target_arch = "wasm32"))]
  let _ffi_metrics_report = injection::FfiMetricsReportOnDrop::new(cli_args.ffi_metrics);
  // Pure-macro expansion caching is active for both single-pass and watch
  // compilation; reset clears any entries from earlier in-process runs.
  runner::macro_cache::reset(true);

  if cli_args.quiet || cli_args.script {
    cli_handlers::suppress_command_guidance();
    calcit::set_quiet_tool_output(true);
  }
  if cli_handlers::should_echo_command(&cli_args) {
    cli_handlers::suppress_command_guidance();
    calcit::set_quiet_tool_output(true);
    if !cli_args.quiet {
      cli_handlers::print_command_echo(&cli_args);
    }
  }
  if cli_args.check_only && (keep_going || public_check_scope) {
    cli_handlers::suppress_command_guidance();
    calcit::set_quiet_tool_output(true);
  }
  // The echo above shows what the user typed; dispatch then uses the analyzer that owns the view.
  let (cli_args, analyze_view) = cli_handlers::normalize_consolidated_views(cli_args)?;
  // The dynamic-method report lists every dispatch that strict checking would
  // reject at its first occurrence, so it preprocesses without strict promotion.
  // It is a read-only migration report and never decides whether code passes.
  let _scan_context =
    matches!(analyze_view, Some(AnalyzeView::DynamicMethods(_))).then(runner::preprocess::dynamic_method_report_context);

  builtins::effects::init_effects_states();

  #[cfg(not(target_arch = "wasm32"))]
  {
    injection::init_async_runtime()?;
    injection::inject_platform_apis();
  }

  if cli_args.check_only && cli_args.incremental {
    return run_incremental_check_only(&cli_args);
  }

  if try_run_standalone_command(&cli_args, &raw_args, &analyze_view)?.is_some() {
    return Ok(());
  }

  let is_eval_mode = matches!(&cli_args.subcommand, Some(CalcitCommand::Eval(_)));
  let mut eval_once = is_eval_mode;
  let assets_watch = cli_args.watch_dir.to_owned();

  if !calcit::quiet_tool_output() {
    eprintln!("{}", format!("calcit version: {}", cli_args::CALCIT_VERSION).dimmed());
  }

  // get dirty functions injected
  #[cfg(not(target_arch = "wasm32"))]
  injection::set_trace_ffi(cli_args.trace_ffi);

  let core_snapshot = calcit_core::core_snapshot_with_options(resolve_core_snapshot_load_options(&cli_args))?;

  if cli_args.disable_stack {
    call_stack::set_using_stack(false);
    if !calcit::quiet_tool_output() {
      println!("stack trace disabled.")
    }
  }

  // Fix consumes compiled evidence, so serialize before loading that evidence.
  let _fix_writer = if matches!(&cli_args.subcommand, Some(CalcitCommand::Fix(options)) if options.apply) {
    Some(calcit::util::atomic_write::SnapshotWriteGuard::acquire(&cli_args.input)?)
  } else {
    None
  };

  let mut loaded = load_program_snapshot(&cli_args)?;

  // Attach built-in core namespaces without replacing a source Snapshot's own
  // calcit.core entries. This matters when developing and testing calcit-core.cirru
  // with an older globally installed `calcit` binary.
  attach_missing_core_namespaces(&mut loaded.snapshot, core_snapshot);
  runner::preprocess::set_project_namespaces(&loaded.project_namespaces);
  push_snapshot_level_advisories(&loaded.snapshot, &loaded.project_namespaces);
  reject_legacy_quoted_declarations(&loaded.snapshot, &loaded.project_namespaces)?;
  if matches!(&cli_args.subcommand, Some(CalcitCommand::EmitIr(_))) {
    codegen::ir_sources::install_ir_sources(&loaded.snapshot, &cli_args.input, &loaded.project_namespaces);
  }

  // now global states
  program::configure_include_base_dir(Some(loaded.include_base_dir));
  {
    let mut prgm = { program::PROGRAM_CODE_DATA.write().expect("open program data") };
    *prgm = program::extract_program_data(&loaded.snapshot)?;
  }
  program::register_program_source(&loaded.snapshot);
  calcit::disk_cache::configure_preprocess_cache_for_snapshot(&loaded.snapshot, &loaded.project_namespaces, None);
  let _disk_cache_flusher = calcit::disk_cache::DiskPreprocessCacheFlusher::new();

  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);

  // make sure builtin classes are touched
  runner::preprocess::ensure_ns_def_compiled(
    calcit::calcit::CORE_NS,
    calcit::calcit::BUILTIN_IMPLS_ENTRY,
    check_warnings,
    &CallStackList::default(),
  )
  .map_err(|e| e.msg)?;

  // Check-only mode: just preprocess/validate without execution or codegen
  let check_only = cli_args.check_only || matches!(&cli_args.subcommand, Some(CalcitCommand::EmitJs(js_opts)) if js_opts.check_only);

  if check_only {
    eval_once = true;
  }

  if is_eval_mode && !check_only {
    run_check_only_without_proof(&loaded.entries, true)?;
  }

  let use_configured_js_mode = should_emit_js(&cli_args.subcommand, loaded.configured_run_mode);
  let js_emit_path = resolved_js_emit_path(&cli_args);

  if !check_only && !is_eval_mode && (cli_args.subcommand.is_none() || use_configured_js_mode) {
    run_entry_proof_preflight(&loaded.entries, use_configured_js_mode.then_some(js_emit_path))?;
  }

  let _static_core = (check_only && cli_args.static_core).then(runner::preprocess::StaticCoreModeGuard::enabled);
  let _native_typed_ir_eval_wrapper = is_eval_mode.then(calcit::typed_ir_eval::NativeTypedIrEvalWrapperGuard::enabled);
  let _native_typed_ir = (cli_args.strict_typed_ir || calcit::typed_ir_eval::native_typed_ir_mode_enabled())
    .then(calcit::typed_ir_eval::NativeTypedIrGuard::enabled);
  #[cfg(not(target_arch = "wasm32"))]
  let _wasm_host_bridge_guard = {
    let eval_dep_roots: Vec<std::path::PathBuf> = match &cli_args.subcommand {
      Some(CalcitCommand::Eval(eval_cmd)) => eval_cmd.dep.iter().map(std::path::PathBuf::from).collect(),
      _ => Vec::new(),
    };
    injection::install_wasi_component_host_bridge_for_program(&cli_args.input, &eval_dep_roots, Some(&loaded.snapshot))
  };

  let task = run_loaded_task(
    &cli_args,
    &analyze_view,
    &loaded.snapshot,
    &loaded.project_namespaces,
    &loaded.entries,
    check_only,
    public_check_scope,
    is_eval_mode,
    use_configured_js_mode,
    loaded.selected_entry_target,
    js_emit_path,
    &mut eval_once,
  );

  let task_result = if eval_once {
    if task.is_err() {
      // Evaluation failures can leave native tasks behind. Enter the same
      // bounded cleanup path used by Ctrl-C before returning the error.
      runner::track::request_shutdown();
    }
    task
  } else {
    // error are only printed in watch mode
    match task {
      Ok(_) => {}
      Err(e) => {
        eprintln!("\nfailed to run, {e}");
      }
    }
    Ok(())
  };

  if !eval_once {
    runner::track::track_task_add();
    let args = cli_args.clone();
    let entries = loaded.entries;
    let js_ffi_watch_files = loaded.js_ffi_watch_files;
    let configured_run_mode = loaded.configured_run_mode;
    std::thread::spawn(move || watch_files(entries, args, assets_watch, js_ffi_watch_files, configured_run_mode));
  }
  #[cfg(not(target_arch = "wasm32"))]
  {
    let async_result = injection::exit_when_async_cleared(eval_once);
    if task_result.is_err()
      && let Err(error) = &async_result
    {
      eprintln!("[Error] async shutdown failed: {error}");
    }
    task_result.and(async_result)
  }
  #[cfg(target_arch = "wasm32")]
  {
    runner::track::exit_when_cleared();
    task_result
  }
}

#[cfg(test)]
mod core_metadata_dispatch_tests {
  use super::*;
  use calcit_core::CoreSnapshotLoadOptions;

  fn parse(args: &[&str]) -> ToplevelCalcit {
    ToplevelCalcit::from_args(&["calcit"], args).unwrap_or_else(|e| panic!("failed to parse {args:?}: {e:?}"))
  }

  #[test]
  fn auto_core_metadata_matches_command_scene() {
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["eval", ", 1"])),
      CoreSnapshotLoadOptions::runtime_only()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["calcit.cirru"])),
      CoreSnapshotLoadOptions::runtime_only()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["--check-only", "calcit.cirru"])),
      CoreSnapshotLoadOptions::runtime_only()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["js"])),
      CoreSnapshotLoadOptions::runtime_only()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["query", "ns"])),
      CoreSnapshotLoadOptions::full()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["docs", "agents"])),
      CoreSnapshotLoadOptions::full()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["analyze", "check-examples", "--ns", "calcit.core"])),
      CoreSnapshotLoadOptions::full()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["test"])),
      CoreSnapshotLoadOptions::with_tests()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["crates/calcit-core/cirru/calcit-core.cirru", "test"])),
      CoreSnapshotLoadOptions::full()
    );
  }

  #[test]
  fn explicit_core_metadata_overrides_auto() {
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["--core-metadata", "none", "query", "ns"])),
      CoreSnapshotLoadOptions::runtime_only()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["--core-metadata", "docs", "eval", ", 1"])),
      CoreSnapshotLoadOptions::with_docs()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["--core-metadata", "tests", "eval", ", 1"])),
      CoreSnapshotLoadOptions::with_tests()
    );
    assert_eq!(
      resolve_core_snapshot_load_options(&parse(&["--core-metadata", "full", "eval", ", 1"])),
      CoreSnapshotLoadOptions::full()
    );
  }
}
