use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use calcit::calcit::LocatedWarning;
use calcit::call_stack::CallStackList;
use calcit::cli_args::{CalcitCommand, ToplevelCalcit};
use calcit::js_ffi_source::{JsFfiSource, parse_js_source};
use calcit::snapshot::ChangesDict;
use calcit::util::string::strip_shebang;
use calcit::{ProgramEntries, builtins, codegen, program, runner, snapshot};
#[cfg(not(target_arch = "wasm32"))]
use calcit_cli::injection;
use colored::Colorize;
use notify::RecursiveMode;
use notify_debouncer_mini::new_debouncer;

use super::check_only::run_entry_proof_preflight;
use super::codegen_run::{
  CodegenTarget, ir_emit_options, js_codegen_target, resolved_js_emit_path, run_codegen_with_timeout, throw_on_warnings,
};

pub(crate) fn should_emit_js(subcommand: &Option<CalcitCommand>, configured_run_mode: snapshot::SnapshotRunMode) -> bool {
  matches!(subcommand, Some(CalcitCommand::EmitJs(_))) || (subcommand.is_none() && configured_run_mode == snapshot::SnapshotRunMode::Js)
}

pub(crate) fn collect_js_ffi_watch_files(
  snapshot: &snapshot::Snapshot,
  sources: &HashMap<String, calcit::JsNamespaceSource>,
) -> Result<HashSet<PathBuf>, String> {
  let mut paths = HashSet::new();
  for (namespace, owner) in sources {
    let root = owner
      .root
      .canonicalize()
      .map_err(|error| format!("{namespace}: cannot resolve JS FFI module root: {error}"))?;
    let file = snapshot
      .files
      .get(namespace)
      .ok_or_else(|| format!("{namespace}: missing JS FFI namespace in loaded Snapshot"))?;
    for (definition, entry) in &file.defs {
      let Some(ffi) = &entry.ffi else { continue };
      let Some(implementation) = parse_js_source(ffi).map_err(|error| format!("{namespace}/{definition}: {error}"))? else {
        continue;
      };
      let JsFfiSource::File { path } = implementation.source else {
        continue;
      };
      let source = owner
        .root
        .join(&path)
        .canonicalize()
        .map_err(|error| format!("{namespace}/{definition}: cannot resolve JS FFI source `{path}`: {error}"))?;
      if !source.starts_with(&root) || !source.is_file() {
        return Err(format!(
          "{namespace}/{definition}: JS FFI source `{path}` escapes its module root or is not a file"
        ));
      }
      paths.insert(source);
    }
  }
  Ok(paths)
}

pub fn watch_files(
  entries: ProgramEntries,
  settings: ToplevelCalcit,
  assets_watch: Option<String>,
  js_ffi_files: HashSet<PathBuf>,
  configured_run_mode: snapshot::SnapshotRunMode,
) {
  println!("\nRunning: in watch mode...\n");
  let (tx, rx) = channel();
  let mut debouncer = new_debouncer(Duration::from_millis(200), tx).expect("create watcher");
  let config = notify::Config::default();
  debouncer
    .watcher()
    .configure(config.with_compare_contents(true))
    .expect("config watcher");

  let inc_path = Path::new(&settings.input)
    .parent()
    .unwrap_or_else(|| Path::new("."))
    .join(".compact-inc.cirru");
  if !inc_path.exists()
    && let Err(e) = fs::write(&inc_path, "").map_err(|e| -> String { e.to_string() })
  {
    eprintln!("file writing error: {e}");
  }

  debouncer.watcher().watch(&inc_path, RecursiveMode::NonRecursive).expect("watch");

  let mut included_files: HashSet<PathBuf> = HashSet::new();
  let mut watched_folders: HashSet<PathBuf> = HashSet::new();
  for folder in js_ffi_files.iter().filter_map(|path| path.parent().map(Path::to_path_buf)) {
    if watched_folders.insert(folder.clone()) {
      if let Err(e) = debouncer.watcher().watch(&folder, RecursiveMode::NonRecursive) {
        eprintln!("failed to watch JS FFI source folder `{}`: {e}", folder.display());
      } else if !calcit::quiet_tool_output() {
        println!("JS FFI sources to watch: {}", folder.display());
      }
    }
  }
  let sync_included_watches =
    |watcher: &mut dyn notify::Watcher, tracked: &mut HashSet<PathBuf>, watched_dirs: &mut HashSet<PathBuf>| {
      for path in program::included_files() {
        tracked.insert(path.clone());
        // Watch direct parent non-recursively when it exists; otherwise walk up
        // to the nearest existing ancestor directory recursively so creating a
        // missing file or subdirectory triggers watch recovery.
        if let Some(parent) = path.parent() {
          if parent.exists() {
            if watched_dirs.insert(parent.to_path_buf()) {
              if let Err(e) = watcher.watch(parent, RecursiveMode::NonRecursive) {
                eprintln!("failed to watch included source folder `{}`: {e}", parent.display());
              } else if !calcit::quiet_tool_output() {
                println!("included sources to watch: {}", parent.display());
              }
            }
          } else if let Some(ancestor) = parent.ancestors().find(|dir| dir.exists())
            && watched_dirs.insert(ancestor.to_path_buf())
          {
            if let Err(e) = watcher.watch(ancestor, RecursiveMode::Recursive) {
              eprintln!("failed to watch ancestor folder `{}`: {e}", ancestor.display());
            } else if !calcit::quiet_tool_output() {
              println!("included ancestor to watch: {}", ancestor.display());
            }
          }
        }
      }
    };
  sync_included_watches(debouncer.watcher(), &mut included_files, &mut watched_folders);

  if let Some(assets_folder) = assets_watch.as_ref() {
    match debouncer.watcher().watch(Path::new(assets_folder), RecursiveMode::Recursive) {
      Ok(_) => {
        println!("assets to watch: {assets_folder}");
      }
      Err(e) => println!("failed to watch path `{assets_folder}`: {e}"),
    }
  };

  while !injection::shutdown_requested() {
    match rx.recv_timeout(Duration::from_millis(100)) {
      Ok(Ok(events)) => {
        if injection::shutdown_requested() {
          break;
        }
        if settings.verbose {
          eprintln!("watch events: {events:?}");
        }
        let js_ffi_changed = events
          .iter()
          .any(|event| js_ffi_files.contains(&event.path) || event.path.canonicalize().is_ok_and(|path| js_ffi_files.contains(&path)));
        let included_changed = events.iter().any(|event| {
          included_files.contains(&event.path) || event.path.canonicalize().is_ok_and(|path| included_files.contains(&path))
        });
        let inc_changed = events.iter().any(|event| event.path == inc_path);
        if included_changed && !inc_changed {
          if let Err(error) = program::clear_runtime_caches_for_reload(entries.init_ns.clone(), entries.reload_ns.clone(), true) {
            eprintln!("failed to invalidate caches for included file change: {error}");
          } else if should_emit_js(&settings.subcommand, configured_run_mode) {
            if let Err(error) = run_codegen_with_timeout(
              &entries,
              resolved_js_emit_path(&settings),
              js_codegen_target(&settings.subcommand),
              settings.timeout,
              settings.verbose,
            ) {
              eprintln!("failed to recompile after included file change: {error}");
            }
          } else if let Some(CalcitCommand::EmitIr(ir_options)) = &settings.subcommand {
            if let Err(error) = run_codegen_with_timeout(
              &entries,
              resolved_js_emit_path(&settings),
              CodegenTarget::Ir(ir_emit_options(ir_options)),
              settings.timeout,
              settings.verbose,
            ) {
              eprintln!("failed to recompile IR after included file change: {error}");
            }
          } else if let Err(error) = calcit::run_program_with_docs(entries.reload_ns.to_owned(), entries.reload_def.to_owned(), &[]) {
            LocatedWarning::print_list(&error.warnings);
            eprintln!("failed to re-evaluate after included file change: {}", error.msg);
          }
          sync_included_watches(debouncer.watcher(), &mut included_files, &mut watched_folders);
          continue;
        }
        if js_ffi_changed && !inc_changed && should_emit_js(&settings.subcommand, configured_run_mode) {
          if let Err(error) = run_codegen_with_timeout(
            &entries,
            resolved_js_emit_path(&settings),
            js_codegen_target(&settings.subcommand),
            settings.timeout,
            settings.verbose,
          ) {
            eprintln!("failed to recompile JS FFI source: {error}");
          }
          continue;
        }
        // load new program code
        let mut content = match fs::read_to_string(&inc_path) {
          Ok(content) => content,
          Err(error) => {
            eprintln!("failed reading inc file {}: {error}", inc_path.display());
            continue;
          }
        };
        strip_shebang(&mut content);
        if content.trim().is_empty() {
          eprintln!("failed re-compiling, got empty inc file");
          continue;
        }
        if let Err(e) = recall_program(&content, &entries, &settings, configured_run_mode, included_changed) {
          eprintln!("error: {e}");
        };
        sync_included_watches(debouncer.watcher(), &mut included_files, &mut watched_folders);
      }
      Ok(Err(e)) => println!("watch error: {e:?}"),
      Err(RecvTimeoutError::Timeout) => {}
      Err(RecvTimeoutError::Disconnected) => {
        eprintln!("watch error: channel disconnected");
        break;
      }
    }
  }
  runner::track::track_task_release();
}

// overwrite previous state
pub(crate) fn recall_program(
  content: &str,
  entries: &ProgramEntries,
  settings: &ToplevelCalcit,
  configured_run_mode: snapshot::SnapshotRunMode,
  force_full_reload: bool,
) -> Result<(), String> {
  ensure_host_running("reload")?;
  println!("\n-------- file change --------\n");

  // Steps:
  // 1. load changes file, and patch to program_code
  // 2. clears runtime caches, gensym counter
  // 3. rerun program, and catch error

  let data = cirru_edn::parse(content).map_err(|e| {
    eprintln!("\nFailed to parse changes file:");
    eprintln!("{e}");
    "Failed to parse changes file".to_string()
  })?;
  let changes: ChangesDict = data.try_into()?;
  ensure_host_running("reload")?;

  // Print change summary
  println!("{} Incremental changes detected:", "→".cyan());
  if !changes.added.is_empty() {
    println!(
      "  {} Added namespaces: {}",
      "+".green(),
      changes.added.keys().map(|k| k.as_ref()).collect::<Vec<_>>().join(", ")
    );
  }
  if !changes.removed.is_empty() {
    println!(
      "  {} Removed namespaces: {}",
      "-".red(),
      changes.removed.iter().map(|k| k.as_ref()).collect::<Vec<_>>().join(", ")
    );
  }
  if !changes.changed.is_empty() {
    for (ns, file_changes) in &changes.changed {
      let mut changes_desc = Vec::new();
      if file_changes.ns.is_some() {
        changes_desc.push("ns".to_string());
      }
      if !file_changes.added_defs.is_empty() {
        changes_desc.push(format!("+{} defs", file_changes.added_defs.len()));
      }
      if !file_changes.changed_defs.is_empty() {
        changes_desc.push(format!("~{} defs", file_changes.changed_defs.len()));
      }
      if !file_changes.removed_defs.is_empty() {
        changes_desc.push(format!("-{} defs", file_changes.removed_defs.len()));
      }
      println!("  {} {}: {}", "~".yellow(), ns, changes_desc.join(", "));
    }
    let code_only = changes.changed.values().map(|info| info.code_only_def_count()).sum::<usize>();
    if code_only > 0 {
      println!(
        "  {} {code_only} code-only definition entries: only code is replaced (changed defs keep loaded metadata, added defs start without schema/doc/examples/ffi/tags); send CodeEntry records to apply metadata",
        "!".yellow()
      );
    }
  }

  program::apply_code_changes(&changes)?;
  if matches!(&settings.subcommand, Some(CalcitCommand::EmitIr(_))) {
    codegen::ir_sources::apply_ir_source_changes(&changes);
  }
  ensure_host_running("reload")?;
  println!("{} Changes applied to program", "✓".green());

  // clear invalidated runtime cache entries
  program::clear_runtime_caches_for_changes(&changes, settings.reload_libs || force_full_reload)?;
  builtins::meta::force_reset_gensym_index()?;
  ensure_host_running("reload")?;
  println!("cleared runtime caches and reset gensym index.");

  // Create a minimal snapshot for documentation lookup during incremental updates
  // In practice, this could be enhanced to maintain documentation state

  let emits_js = should_emit_js(&settings.subcommand, configured_run_mode);
  let js_emit_path = resolved_js_emit_path(settings);
  // A reload is audited like startup, so it cannot run or emit what startup rejects.
  let preflight = if settings.subcommand.is_none() || emits_js {
    run_entry_proof_preflight(entries, emits_js.then_some(js_emit_path))
  } else {
    Ok(())
  };
  let task = if let Err(error) = preflight {
    Err(error)
  } else if emits_js {
    run_codegen_with_timeout(
      entries,
      js_emit_path,
      js_codegen_target(&settings.subcommand),
      settings.timeout,
      settings.verbose,
    )
  } else if let Some(CalcitCommand::EmitIr(ir_options)) = &settings.subcommand {
    run_codegen_with_timeout(
      entries,
      js_emit_path,
      CodegenTarget::Ir(ir_emit_options(ir_options)),
      settings.timeout,
      settings.verbose,
    )
  } else {
    // run from `reload_fn` after reload
    let started_time = Instant::now();
    let task_size = runner::track::count_pending_tasks();
    println!("checking pending tasks: {task_size}");
    if task_size > 1 {
      // when there's services, make sure their code get preprocessed too
      let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);
      if let Err(e) =
        runner::preprocess::ensure_ns_def_compiled(&entries.init_ns, &entries.init_def, check_warnings, &CallStackList::default())
      {
        return Err(e.to_string());
      }

      let warnings = check_warnings.borrow();
      throw_on_warnings(&warnings)?;
    }
    let v = calcit::run_program_with_docs(entries.reload_ns.to_owned(), entries.reload_def.to_owned(), &[]).map_err(|e| {
      LocatedWarning::print_list(&e.warnings);
      e.msg
    })?;
    let duration = Instant::now().duration_since(started_time);
    if !calcit::quiet_tool_output() {
      eprintln!("{}{}", format!("took {}ms: ", duration.as_micros() as f64 / 1000.0).dimmed(), v);
    }
    Ok(())
  };

  match task {
    Ok(_) => {}
    Err(e) => {
      eprintln!("\nfailed to reload, {e}")
    }
  }

  Ok(())
}

pub(crate) fn ensure_host_running(operation: &str) -> Result<(), String> {
  if injection::shutdown_requested() {
    Err(format!("{operation} interrupted by host shutdown"))
  } else {
    Ok(())
  }
}
