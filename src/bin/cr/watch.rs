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

#[cfg(feature = "wasm")]
mod wasm_watch {
  use std::collections::{BTreeSet, HashSet};
  use std::fs;
  use std::io::Write;
  use std::path::{Component as PathComponent, Path, PathBuf};
  use std::process::Command;
  use std::sync::mpsc::{RecvTimeoutError, channel};
  use std::time::Duration;

  use calcit::cli_args::ToplevelCalcit;
  use calcit::snapshot;
  use calcit::util::string::strip_shebang;
  use calcit::wasm::{WasiWorld, WasmBoundary, WasmCliOptions, WasmTarget};
  #[cfg(not(target_arch = "wasm32"))]
  use calcit_cli::injection;
  use notify::RecursiveMode;
  use notify_debouncer_mini::new_debouncer;

  /// Canonicalize the longest existing prefix of `path` and re-append any not-yet-existing
  /// trailing segments so path comparisons work reliably across macOS `/var` -> `/private/var`
  /// symlinks even before an output or included file exists.
  fn normalize_for_watch_compare(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
      path.to_path_buf()
    } else {
      std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
    };
    if let Ok(canon) = fs::canonicalize(&abs) {
      return canon;
    }
    let mut missing_tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur: &Path = &abs;
    while let Some(parent) = cur.parent() {
      if let Some(name) = cur.file_name() {
        missing_tail.push(name.to_os_string());
      }
      if let Ok(canon_parent) = fs::canonicalize(parent) {
        let mut rebuilt = canon_parent;
        for seg in missing_tail.into_iter().rev() {
          rebuilt.push(seg);
        }
        return rebuilt;
      }
      cur = parent;
    }
    abs
  }

  fn collect_static_include_paths_in_cirru(node: &cirru_parser::Cirru, base_dir: &Path, out: &mut HashSet<PathBuf>) {
    if let cirru_parser::Cirru::List(items) = node {
      if items.len() == 2
        && let (Some(cirru_parser::Cirru::Leaf(head)), Some(cirru_parser::Cirru::Leaf(arg))) = (items.first(), items.get(1))
        && matches!(head.as_ref(), "include-text" | "include-bytes")
      {
        let arg_str: &str = arg.as_ref();
        let rel = arg_str.strip_prefix('|').unwrap_or(arg_str).trim();
        if !rel.is_empty() && !Path::new(rel).is_absolute() {
          out.insert(normalize_for_watch_compare(&base_dir.join(rel)));
        }
      }
      for child in items {
        collect_static_include_paths_in_cirru(child, base_dir, out);
      }
    }
  }

  fn collect_static_includes_from_snapshot(snap: &snapshot::Snapshot, base_dir: &Path, out: &mut HashSet<PathBuf>) {
    for file in snap.files.values() {
      for entry in file.defs.values() {
        collect_static_include_paths_in_cirru(&entry.code, base_dir, out);
      }
    }
  }

  #[derive(Default)]
  struct WasmWatchDiscovery {
    non_recursive_dirs: BTreeSet<PathBuf>,
    recursive_dirs: BTreeSet<PathBuf>,
    included_files: HashSet<PathBuf>,
    provider_wasm_files: HashSet<PathBuf>,
  }

  fn discover_wasm_watch_targets(
    options: &WasmCliOptions,
    target: WasmTarget,
    assets_watch: Option<&str>,
    normalized_output: &Path,
  ) -> WasmWatchDiscovery {
    let mut state = WasmWatchDiscovery::default();
    let input_path = PathBuf::from(&options.input);
    let base_dir_raw = input_path
      .parent()
      .filter(|p| !p.as_os_str().is_empty())
      .unwrap_or_else(|| Path::new("."));
    let base_dir = normalize_for_watch_compare(base_dir_raw);
    if base_dir.exists() {
      state.non_recursive_dirs.insert(base_dir.clone());
    } else if let Some(anc) = base_dir.ancestors().find(|d| d.exists()) {
      state.recursive_dirs.insert(anc.to_path_buf());
    }

    if let Some(assets) = assets_watch {
      let norm_assets = normalize_for_watch_compare(Path::new(assets));
      if norm_assets.exists() {
        state.recursive_dirs.insert(norm_assets);
      }
    }

    for path in options.compose.values() {
      let norm = normalize_for_watch_compare(path);
      if norm != normalized_output {
        state.provider_wasm_files.insert(norm);
      }
    }

    let mut module_roots: BTreeSet<PathBuf> = BTreeSet::new();
    module_roots.insert(base_dir.clone());

    if let Ok(mut content) = fs::read_to_string(&input_path) {
      strip_shebang(&mut content);
      if let Ok(data) = cirru_edn::parse(&content)
        && let Ok(mut snap) = snapshot::load_snapshot_data(&data, &options.input)
      {
        collect_static_includes_from_snapshot(&snap, &base_dir, &mut state.included_files);
        let _ = snap.select_entry(options.entry.as_deref());
        let module_folder = calcit::project_module_folder(&base_dir);
        let module_list = snap.active_entry().map(|e| e.modules.clone()).unwrap_or_default();
        if let Ok(module_paths) = calcit::resolve_effective_module_paths(&module_list, &base_dir, &module_folder, false) {
          for module_path in &module_paths {
            if let Ok(loaded) = calcit::load_module_with_sources(module_path, &base_dir, &module_folder) {
              for src in &loaded.source_paths {
                if let Some(parent) = src.parent() {
                  let norm_parent = normalize_for_watch_compare(parent);
                  state.non_recursive_dirs.insert(norm_parent.clone());
                  collect_static_includes_from_snapshot(&loaded.snapshot, &norm_parent, &mut state.included_files);
                  module_roots.insert(norm_parent);
                }
              }
            }
          }
        }
      }
    }

    if target == WasmTarget::Wasi && options.boundary == WasmBoundary::Component && !options.emit_core {
      for root in &module_roots {
        if let Ok(providers) = calcit::wasm::discover_verified_wasi_components_from_deps(root) {
          for provider in providers.into_values() {
            let norm = normalize_for_watch_compare(&provider.path);
            if norm != normalized_output {
              state.provider_wasm_files.insert(norm);
            }
          }
        }
      }
    }

    for tracked in state.included_files.iter().chain(state.provider_wasm_files.iter()) {
      if let Some(parent) = tracked.parent() {
        if parent.exists() {
          state.non_recursive_dirs.insert(parent.to_path_buf());
        } else if let Some(ancestor) = parent.ancestors().find(|dir| dir.exists()) {
          state.recursive_dirs.insert(ancestor.to_path_buf());
        }
      }
    }

    state
  }

  fn is_internal_non_module_calcit_path(path: &Path) -> bool {
    let mut comps = path.components().peekable();
    while let Some(comp) = comps.next() {
      if let PathComponent::Normal(seg) = comp
        && seg == ".calcit"
      {
        return !matches!(comps.peek(), Some(PathComponent::Normal(next)) if *next == "modules");
      }
    }
    false
  }

  fn is_ephemeral_temp_filename(name: &str) -> bool {
    name == ".DS_Store"
      || name == ".compact-inc.cirru"
      || name.ends_with('~')
      || name.ends_with(".swp")
      || name.ends_with(".swo")
      || name.ends_with(".tmp")
      || name.contains(".tmp.")
  }

  fn is_relevant_wasm_watch_event(
    raw_event_path: &Path,
    normalized_output: &Path,
    normalized_assets_dir: Option<&Path>,
    discovery: &WasmWatchDiscovery,
  ) -> bool {
    let norm = normalize_for_watch_compare(raw_event_path);
    if norm == normalized_output {
      return false;
    }
    if is_internal_non_module_calcit_path(&norm) {
      return false;
    }
    if let Some(file_name) = norm.file_name().and_then(|n| n.to_str())
      && is_ephemeral_temp_filename(file_name)
    {
      return false;
    }
    if discovery.included_files.contains(&norm) || discovery.provider_wasm_files.contains(&norm) {
      return true;
    }
    if let Some(assets_dir) = normalized_assets_dir
      && norm.starts_with(assets_dir)
    {
      return true;
    }
    norm.extension().and_then(|e| e.to_str()) == Some("cirru")
  }

  fn build_clean_wasm_child_args(cli_args: &ToplevelCalcit, options: &WasmCliOptions, target: WasmTarget) -> Vec<String> {
    let mut args = Vec::new();
    if cli_args.quiet {
      args.push("-q".to_owned());
    }
    if cli_args.verbose {
      args.push("--verbose".to_owned());
    }
    if cli_args.no_proof_audit {
      args.push("--no-proof-audit".to_owned());
    }
    if cli_args.deny_migration_warnings {
      args.push("--deny-migration-warnings".to_owned());
    }
    if cli_args.disable_stack {
      args.push("--disable-stack".to_owned());
    }
    if cli_args.tips {
      args.push("--tips".to_owned());
    }
    if let Some(level) = &cli_args.tips_level {
      args.push("--tips-level".to_owned());
      args.push(level.clone());
    }

    let subcmd = match target {
      WasmTarget::Core => "wasm",
      WasmTarget::Wasi => "wasi",
    };
    args.push(subcmd.to_owned());
    args.push(options.input.clone());

    if let Some(out_file) = &options.output_file {
      args.push("--output".to_owned());
      args.push(out_file.clone());
    } else {
      args.push("--emit-path".to_owned());
      args.push(options.emit_path.clone());
    }
    if let Some(entry) = &options.entry {
      args.push("--entry".to_owned());
      args.push(entry.clone());
    }
    if let Some(init_fn) = &options.init_fn {
      args.push("--init-fn".to_owned());
      args.push(init_fn.clone());
    }
    if let Some(reload_fn) = &options.reload_fn {
      args.push("--reload-fn".to_owned());
      args.push(reload_fn.clone());
    }
    let boundary_str = match options.boundary {
      WasmBoundary::Native => "native",
      WasmBoundary::Component => "component",
    };
    args.push("--boundary".to_owned());
    args.push(boundary_str.to_owned());
    if options.check_only {
      args.push("--check-only".to_owned());
    }
    if target == WasmTarget::Wasi {
      let world_str = match options.world {
        WasiWorld::Command => "command",
        WasiWorld::Http => "http",
        WasiWorld::Realtime => "realtime",
        WasiWorld::Component => "component",
      };
      args.push("--world".to_owned());
      args.push(world_str.to_owned());
      if let Some(ver) = &options.wasi_version {
        args.push("--wasi-version".to_owned());
        args.push(ver.to_string());
      }
      if options.emit_core {
        args.push("--emit-core".to_owned());
      }
      for (iface, path) in &options.compose {
        args.push("--compose".to_owned());
        args.push(format!("{iface}={}", path.display()));
      }
    }
    args
  }

  fn run_clean_wasm_compile_pass(exe: &Path, child_args: &[String]) -> bool {
    match Command::new(exe).args(child_args).status() {
      Ok(status) => status.success(),
      Err(err) => {
        eprintln!("watch: failed to invoke compiler subprocess `{}`: {err}", exe.display());
        false
      }
    }
  }

  pub(crate) fn watch_wasm_target(cli_args: &ToplevelCalcit, options: &WasmCliOptions, target: WasmTarget) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("failed to locate current `calcit` executable for watch mode: {e}"))?;
    let child_args = build_clean_wasm_child_args(cli_args, options, target);
    let normalized_output = normalize_for_watch_compare(&calcit::wasm::wasm_cli::resolved_wasm_output_path(options));
    let normalized_assets_dir = cli_args.watch_dir.as_deref().map(|dir| normalize_for_watch_compare(Path::new(dir)));

    let (tx, rx) = channel();
    let mut debouncer = new_debouncer(Duration::from_millis(180), tx).map_err(|e| format!("failed to initialize file watcher: {e}"))?;
    let _ = debouncer.watcher().configure(notify::Config::default().with_compare_contents(true));

    let mut watched_non_recursive: HashSet<PathBuf> = HashSet::new();
    let mut watched_recursive: HashSet<PathBuf> = HashSet::new();

    let sync_watches =
      |watcher: &mut dyn notify::Watcher, non_rec: &mut HashSet<PathBuf>, rec: &mut HashSet<PathBuf>| -> WasmWatchDiscovery {
        let discovery = discover_wasm_watch_targets(options, target, cli_args.watch_dir.as_deref(), &normalized_output);
        for dir in &discovery.non_recursive_dirs {
          if dir.exists() && non_rec.insert(dir.clone()) {
            if let Err(err) = watcher.watch(dir, RecursiveMode::NonRecursive) {
              eprintln!("failed to watch directory `{}`: {err}", dir.display());
            } else if cli_args.verbose && !calcit::quiet_tool_output() {
              println!("watching directory: {}", dir.display());
            }
          }
        }
        for dir in &discovery.recursive_dirs {
          if dir.exists() && rec.insert(dir.clone()) {
            if let Err(err) = watcher.watch(dir, RecursiveMode::Recursive) {
              eprintln!("failed to watch directory recursively `{}`: {err}", dir.display());
            } else if cli_args.verbose && !calcit::quiet_tool_output() {
              println!("watching directory (recursive): {}", dir.display());
            }
          }
        }
        discovery
      };

    let _ = sync_watches(debouncer.watcher(), &mut watched_non_recursive, &mut watched_recursive);

    if !calcit::quiet_tool_output() {
      println!("\nRunning: in watch mode...\n");
      let _ = std::io::stdout().flush();
    }

    if !run_clean_wasm_compile_pass(&exe, &child_args) {
      eprintln!("watch: initial build failed; waiting for file changes...");
      let _ = std::io::stderr().flush();
    }
    let mut discovery = sync_watches(debouncer.watcher(), &mut watched_non_recursive, &mut watched_recursive);

    while !injection::shutdown_requested() {
      match rx.recv_timeout(Duration::from_millis(100)) {
        Ok(Ok(events)) => {
          if injection::shutdown_requested() {
            break;
          }
          let mut all_events = events;
          while let Ok(Ok(more)) = rx.try_recv() {
            all_events.extend(more);
          }
          if cli_args.verbose {
            eprintln!("watch events: {all_events:?}");
          }
          let relevant = all_events
            .iter()
            .any(|ev| is_relevant_wasm_watch_event(&ev.path, &normalized_output, normalized_assets_dir.as_deref(), &discovery));
          if !relevant {
            continue;
          }
          if !calcit::quiet_tool_output() {
            println!("\n-------- file change --------\n");
            let _ = std::io::stdout().flush();
          }
          if !run_clean_wasm_compile_pass(&exe, &child_args) {
            eprintln!("watch: rebuild failed; waiting for next change...");
            let _ = std::io::stderr().flush();
          }
          discovery = sync_watches(debouncer.watcher(), &mut watched_non_recursive, &mut watched_recursive);
        }
        Ok(Err(err)) => eprintln!("watch error: {err:?}"),
        Err(RecvTimeoutError::Timeout) => {}
        Err(RecvTimeoutError::Disconnected) => {
          eprintln!("watch error: channel disconnected");
          break;
        }
      }
    }
    Ok(())
  }
}

#[cfg(feature = "wasm")]
pub(crate) use wasm_watch::watch_wasm_target;
