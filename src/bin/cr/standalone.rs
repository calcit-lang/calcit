use calcit::cli_args::{AnalyzeSubcommand, CalcitCommand, ToplevelCalcit};
use calcit::program;
use calcit_cli::{analysis_cache, apply_strict_feature_policy_defaults, cli_handlers, verification};
use cli_handlers::AnalyzeView;

use super::advisories::{push_snapshot_level_advisories, reject_legacy_quoted_declarations};
use super::analyze::{analysis_program_entries, run_check_types, run_deprecated, run_dynamic_methods, run_weak_types};

#[cfg(feature = "wasm")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_public_wasm_options(
  cli_args: &ToplevelCalcit,
  explicit_top_emit_path: bool,
  input: Option<&str>,
  emit_path: Option<&str>,
  output: Option<&str>,
  init_fn: Option<&str>,
  reload_fn: Option<&str>,
  entry: Option<&str>,
  check_only: bool,
) -> Result<calcit::wasm::WasmCliOptions, String> {
  if (emit_path.is_some() || explicit_top_emit_path) && output.is_some() {
    return Err("Choose either `--emit-path <dir>` or `--output <file.wasm>`, not both".to_owned());
  }
  Ok(calcit::wasm::WasmCliOptions {
    input: input.unwrap_or(&cli_args.input).to_owned(),
    emit_path: emit_path.unwrap_or(&cli_args.emit_path).to_owned(),
    output_file: output.map(str::to_owned),
    init_fn: init_fn.or(cli_args.init_fn.as_deref()).map(str::to_owned),
    reload_fn: reload_fn.or(cli_args.reload_fn.as_deref()).map(str::to_owned),
    entry: entry.or(cli_args.entry.as_deref()).map(str::to_owned),
    check_only: check_only || cli_args.check_only,
    boundary: calcit::wasm::WasmBoundary::Native,
    world: calcit::wasm::WasiWorld::Command,
    wasi_version: None,
    emit_core: false,
    compose: std::collections::BTreeMap::new(),
  })
}

/// Handle standalone commands that do not need full program loading.
/// Returns `Ok(Some(()))` if handled, `Ok(None)` if full program loading is needed.
pub(crate) fn try_run_standalone_command(
  cli_args: &ToplevelCalcit,
  raw_args: &[String],
  analyze_view: &Option<AnalyzeView>,
) -> Result<Option<()>, String> {
  match &cli_args.subcommand {
    #[cfg(feature = "wasm")]
    Some(CalcitCommand::EmitWasm(command)) => {
      let explicit_top_emit_path = raw_args
        .iter()
        .skip(1)
        .take_while(|arg| arg.as_str() != "wasm")
        .any(|arg| arg == "--emit-path" || arg.starts_with("--emit-path="));
      let mut options = resolve_public_wasm_options(
        cli_args,
        explicit_top_emit_path,
        command.input.as_deref(),
        command.emit_path.as_deref(),
        command.output.as_deref(),
        command.init_fn.as_deref(),
        command.reload_fn.as_deref(),
        command.entry.as_deref(),
        command.check_only,
      )?;
      options.boundary = command.boundary.parse()?;
      calcit::wasm::wasm_cli::validate_wasm_cli_options(&options, calcit::wasm::WasmTarget::Core)?;
      if cli_args.watch || command.watch {
        super::watch::watch_wasm_target(cli_args, &options, calcit::wasm::WasmTarget::Core)?;
        return Ok(Some(()));
      }
      calcit::wasm::wasm_cli::run_with_snapshot_hooks(
        &options,
        calcit::wasm::WasmTarget::Core,
        |snapshot, _| apply_strict_feature_policy_defaults(snapshot),
        |snapshot, project_namespaces| {
          push_snapshot_level_advisories(snapshot, project_namespaces);
          reject_legacy_quoted_declarations(snapshot, project_namespaces)
        },
      )?;
      return Ok(Some(()));
    }
    #[cfg(feature = "wasm")]
    Some(CalcitCommand::EmitWasi(command)) => {
      let explicit_top_emit_path = raw_args
        .iter()
        .skip(1)
        .take_while(|arg| arg.as_str() != "wasi")
        .any(|arg| arg == "--emit-path" || arg.starts_with("--emit-path="));
      let mut options = resolve_public_wasm_options(
        cli_args,
        explicit_top_emit_path,
        command.input.as_deref(),
        command.emit_path.as_deref(),
        command.output.as_deref(),
        command.init_fn.as_deref(),
        command.reload_fn.as_deref(),
        command.entry.as_deref(),
        command.check_only,
      )?;
      options.world = command.world.parse()?;
      options.wasi_version = command.wasi_version.as_deref().map(str::parse).transpose()?;
      options.emit_core = command.emit_core;
      options.boundary = command.boundary.parse()?;
      for raw in &command.compose {
        let (iface, path) = calcit::wasm::parse_compose_cli_arg(raw)?;
        options.compose.insert(iface, path);
      }
      calcit::wasm::wasm_cli::validate_wasm_cli_options(&options, calcit::wasm::WasmTarget::Wasi)?;
      if cli_args.watch || command.watch {
        super::watch::watch_wasm_target(cli_args, &options, calcit::wasm::WasmTarget::Wasi)?;
        return Ok(Some(()));
      }
      calcit::wasm::wasm_cli::run_with_snapshot_hooks(
        &options,
        calcit::wasm::WasmTarget::Wasi,
        |snapshot, _| apply_strict_feature_policy_defaults(snapshot),
        |snapshot, project_namespaces| {
          push_snapshot_level_advisories(snapshot, project_namespaces);
          reject_legacy_quoted_declarations(snapshot, project_namespaces)
        },
      )?;
      return Ok(Some(()));
    }
    #[cfg(not(feature = "wasm"))]
    Some(CalcitCommand::EmitWasm(_)) | Some(CalcitCommand::EmitWasi(_)) => {
      return Err("WASM and WASI code generation are disabled in this Calcit build; install a WASM-enabled release or build with `--features wasm`.".to_owned());
    }
    Some(CalcitCommand::Query(query_cmd)) => {
      cli_handlers::handle_query_command(query_cmd, &cli_args.input, cli_args.entry.as_deref())?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Docs(docs_cmd)) => {
      cli_handlers::handle_docs_command(docs_cmd)?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Cirru(cirru_cmd)) => {
      cli_handlers::handle_cirru_command(cirru_cmd)?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Edit(edit_cmd)) => {
      cli_handlers::handle_edit_command(edit_cmd, &cli_args.input)?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Tree(tree_cmd)) => {
      cli_handlers::handle_tree_command(tree_cmd, &cli_args.input)?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Cursor(cursor_cmd)) => {
      cli_handlers::handle_cursor_command(cursor_cmd, &cli_args.input)?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Config(config_cmd)) => {
      cli_handlers::handle_config_command(config_cmd, &cli_args.input)?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Ffi(ffi_cmd)) => {
      cli_handlers::handle_ffi_command(ffi_cmd, &cli_args.input)?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Init(init_cmd)) => {
      cli_handlers::handle_init_command(init_cmd)?;
      return Ok(Some(()));
    }
    Some(CalcitCommand::Analyze(_)) if analyze_view.is_some() => match analyze_view.as_ref().expect("checked above") {
      AnalyzeView::Coverage(options) => {
        let (mut snapshot, input_cache) = if options.incremental {
          let (snapshot, stats, _) =
            analysis_cache::load_snapshot_for_incremental_analysis(&cli_args.input, cli_args.entry.as_deref())?;
          (snapshot, Some(stats))
        } else {
          (
            cli_handlers::load_snapshot_for_static_analysis(&cli_args.input, cli_args.entry.as_deref())?,
            None,
          )
        };
        apply_strict_feature_policy_defaults(&mut snapshot)?;
        run_check_types(options, &snapshot, &cli_args.input, input_cache)?;
        return Ok(Some(()));
      }
      AnalyzeView::CallGraphDiff(diff_cmd) => {
        cli_handlers::handle_call_graph_diff_command(diff_cmd, &cli_args.input)?;
        return Ok(Some(()));
      }
      AnalyzeView::DynamicMethods(options) if options.incremental => {
        let (mut snapshot, input_cache, project_namespaces) =
          analysis_cache::load_snapshot_for_incremental_analysis(&cli_args.input, cli_args.entry.as_deref())?;
        input_cache.ensure_complete()?;
        apply_strict_feature_policy_defaults(&mut snapshot)?;
        let entries = analysis_program_entries(&snapshot, cli_args.init_fn.as_deref(), cli_args.reload_fn.as_deref())?;
        run_dynamic_methods(
          options,
          &entries,
          &snapshot,
          &project_namespaces,
          &cli_args.input,
          Some(input_cache),
        )?;
        return Ok(Some(()));
      }
      AnalyzeView::DeprecatedCalls(options) => {
        let mut snapshot = cli_handlers::load_snapshot_for_static_analysis(&cli_args.input, cli_args.entry.as_deref())?;
        apply_strict_feature_policy_defaults(&mut snapshot)?;
        run_deprecated(options, &snapshot)?;
        return Ok(Some(()));
      }
      AnalyzeView::DynamicMethods(_) | AnalyzeView::CountCalls(_) | AnalyzeView::EffectsGraph(_) => {}
    },
    Some(CalcitCommand::Analyze(analyze_cmd)) => match &analyze_cmd.subcommand {
      AnalyzeSubcommand::ProgramDiff(diff_cmd) => {
        cli_handlers::handle_program_diff_command(diff_cmd, &cli_args.input)?;
        return Ok(Some(()));
      }
      AnalyzeSubcommand::ApiDiff(api_diff_cmd) => {
        cli_handlers::handle_api_diff_command(api_diff_cmd, &cli_args.input)?;
        return Ok(Some(()));
      }
      AnalyzeSubcommand::WeakTypes(options) => {
        if !options.schema_evidence {
          let (mut snapshot, input_cache) = if options.incremental {
            let (snapshot, stats, _) =
              analysis_cache::load_snapshot_for_incremental_analysis(&cli_args.input, cli_args.entry.as_deref())?;
            (snapshot, Some(stats))
          } else {
            (
              cli_handlers::load_snapshot_for_static_analysis(&cli_args.input, cli_args.entry.as_deref())?,
              None,
            )
          };
          apply_strict_feature_policy_defaults(&mut snapshot)?;
          if options.ffi_evidence {
            let program_data = program::extract_program_data_silent(&snapshot)?;
            *program::PROGRAM_CODE_DATA.write().expect("open program data for FFI evidence") = program_data;
          }
          run_weak_types(options, &snapshot, &cli_args.input, input_cache)?;
          return Ok(Some(()));
        }
      }
      AnalyzeSubcommand::Verify(options) => {
        verification::run(options, &cli_args.input)?;
        return Ok(Some(()));
      }
      _ => {}
    },
    _ => {}
  }
  Ok(None)
}
