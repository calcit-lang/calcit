use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use calcit::cli_args::{AnalyzeSubcommand, CalcitCommand, EvalCommand, ToplevelCalcit};
use calcit::util::string::strip_shebang;
use calcit::{ProgramEntries, codegen, snapshot, util};
use calcit_cli::apply_strict_feature_policy_defaults;
use cirru_parser::Cirru;
use colored::Colorize;

use super::watch::{collect_js_ffi_watch_files, should_emit_js};

pub(crate) struct LoadedProgram {
  pub(crate) snapshot: snapshot::Snapshot,
  pub(crate) project_namespaces: HashSet<String>,
  pub(crate) entries: ProgramEntries,
  pub(crate) configured_run_mode: snapshot::SnapshotRunMode,
  pub(crate) selected_entry_target: Option<snapshot::SnapshotTarget>,
  pub(crate) js_ffi_watch_files: HashSet<PathBuf>,
  pub(crate) include_base_dir: PathBuf,
}

pub(crate) fn merge_js_namespace_sources(
  target: &mut HashMap<String, calcit::JsNamespaceSource>,
  incoming: HashMap<String, calcit::JsNamespaceSource>,
) -> Result<(), String> {
  for (namespace, source) in incoming {
    if let Some(previous) = target.insert(namespace.clone(), source.clone())
      && previous != source
    {
      return Err(format!(
        "namespace `{namespace}` has conflicting JS FFI source owners: {previous:?} and {source:?}"
      ));
    }
  }
  Ok(())
}

pub(crate) fn register_project_js_namespace_sources(
  target: &mut HashMap<String, calcit::JsNamespaceSource>,
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  base_dir: &Path,
) -> Result<(), String> {
  for namespace in project_namespaces {
    if !snapshot.files.get(namespace).is_some_and(|file| {
      file.defs.values().any(|entry| {
        entry
          .ffi
          .as_ref()
          .is_some_and(|ffi| calcit::js_ffi_source::parse_js_source(ffi).ok().flatten().is_some())
      })
    }) {
      continue;
    }
    target.insert(
      namespace.clone(),
      calcit::JsNamespaceSource {
        module: snapshot.package.clone(),
        version: calcit::module_manifest_version(base_dir)?.unwrap_or_else(|| snapshot.version.clone()),
        root: if base_dir.as_os_str().is_empty() {
          PathBuf::from(".")
        } else {
          base_dir.to_path_buf()
        },
      },
    );
  }
  Ok(())
}

/// `calcit eval --dep` has no project entry of its own, so the eval entry takes
/// the type-slot bindings each dependency declares on its default entry. Two
/// dependencies that bind the same slot to different types are rejected rather
/// than resolved by load order.
pub(crate) fn inherit_eval_dep_type_slots(
  inherited: &mut HashMap<String, (String, String)>,
  dep_slots: &HashMap<String, String>,
  module_path: &str,
) -> Result<(), String> {
  let mut slots: Vec<(&String, &String)> = dep_slots.iter().collect();
  slots.sort();
  for (slot, binding) in slots {
    match inherited.get(slot) {
      Some((existing, owner)) if existing != binding => {
        return Err(format!(
          "type slot `:{slot}` is bound to `{existing}` by `{owner}` but to `{binding}` by `{module_path}`; `calcit eval --dep` cannot pick one"
        ));
      }
      Some(_) => {}
      None => {
        inherited.insert(slot.clone(), (binding.clone(), module_path.to_owned()));
      }
    }
  }
  Ok(())
}

fn load_eval_snapshot(
  command: &EvalCommand,
  base_dir: &Path,
  module_folder: &Path,
  snapshot: &mut snapshot::Snapshot,
  project_namespaces: &mut HashSet<String>,
  js_namespace_sources: &mut HashMap<String, calcit::JsNamespaceSource>,
  include_base_dir: &mut PathBuf,
) -> Result<(), String> {
  let snippet = match (&command.snippet, command.stdin) {
    (Some(_), true) => return Err("Choose either a positional snippet or `calcit eval --stdin`, not both.".to_string()),
    (Some(snippet), false) => snippet.clone(),
    (None, true) => {
      let mut snippet = String::new();
      std::io::Read::read_to_string(&mut std::io::stdin(), &mut snippet).map_err(|e| format!("Failed to read from stdin: {e}"))?;
      if snippet.trim().is_empty() {
        return Err("No snippet read from stdin for `calcit eval --stdin`.".to_string());
      }
      snippet
    }
    (None, false) => return Err("No snippet provided. Pass a positional snippet or use `calcit eval --stdin`.".to_string()),
  };
  let mut main_file = snapshot::create_file_from_snippet(&snippet)?;
  // Explicit eval dependencies have no authoritative project package to filter
  // or prefer. Merge their namespaces strictly before installing the snippet.
  let snippet_package = std::mem::take(&mut snapshot.package);
  let mut eval_module_paths = HashSet::new();
  let mut inherited_type_slots: HashMap<String, (String, String)> = HashMap::new();

  for module_path in &command.dep {
    // Reuse equivalent directory aliases without changing the first source.
    // A file-only symlink can have a different JS resource directory, so
    // canonicalize the containing directory rather than the Snapshot file.
    let (_, module_snapshot_path, _) = calcit::resolve_module_snapshot_path(module_path, base_dir, module_folder);
    if eval_module_paths.is_empty()
      && let Some(dep_parent) = module_snapshot_path.parent()
    {
      *include_base_dir = if dep_parent.as_os_str().is_empty() {
        PathBuf::from(".")
      } else {
        dep_parent.to_path_buf()
      };
    }
    let module_identity = module_snapshot_path
      .parent()
      .and_then(|parent| parent.join(".").canonicalize().ok())
      .zip(module_snapshot_path.file_name())
      .map(|(parent, name)| parent.join(name));
    if module_identity.as_ref().is_some_and(|path| !eval_module_paths.insert(path.clone())) {
      continue;
    }
    let loaded = calcit::load_module_with_sources(module_path, base_dir, module_folder)?;
    merge_js_namespace_sources(js_namespace_sources, loaded.namespace_sources)?;
    calcit::merge_module_files(snapshot, &loaded.snapshot, module_path)?;
    if let Some(dep_entry) = loaded.snapshot.entries.get(snapshot::DEFAULT_ENTRY_NAME) {
      inherit_eval_dep_type_slots(&mut inherited_type_slots, &dep_entry.type_slots, module_path)?;
    }
  }
  snapshot.package = snippet_package;
  // Keep the historical namespace when available, without replacing a loaded
  // application's app.main (or any other existing namespace).
  let mut eval_namespace = String::from("app.main");
  let mut suffix = 0;
  while snapshot.files.contains_key(&eval_namespace) {
    eval_namespace = format!("app.__calcit_eval_{suffix}__");
    suffix += 1;
  }
  if let Cirru::List(items) = &mut main_file.ns.code {
    items[1] = Cirru::leaf(eval_namespace.as_str());
  }
  let entry = snapshot.entries.get_mut(snapshot::DEFAULT_ENTRY_NAME).expect("default eval entry");
  for (slot, (binding, _)) in inherited_type_slots {
    entry.type_slots.entry(slot).or_insert(binding);
  }
  entry.init_fn = format!("{eval_namespace}/main!");
  entry.reload_fn = format!("{eval_namespace}/reload!");
  snapshot.files.insert(eval_namespace.clone(), main_file);
  project_namespaces.insert(eval_namespace);
  Ok(())
}

fn load_project_snapshot(
  cli_args: &ToplevelCalcit,
  input_path: &Path,
  base_dir: &Path,
  module_folder: &Path,
  snapshot: &mut snapshot::Snapshot,
  project_namespaces: &mut HashSet<String>,
  js_namespace_sources: &mut HashMap<String, calcit::JsNamespaceSource>,
) -> Result<(), String> {
  let input_path_str = input_path.to_string_lossy().to_string();
  calcit::validate_snapshot_path(input_path)?;
  if !input_path.exists() {
    return Err(format!("{} does not exist", input_path.display()));
  }
  // load entry file
  let mut content = fs::read_to_string(input_path).unwrap_or_else(|_| panic!("expected Cirru snapshot: {}", input_path.display()));
  strip_shebang(&mut content);
  let data = cirru_edn::parse(&content).map_err(|e| {
    eprintln!("\nFailed to parse entry file '{}':", input_path.display());
    eprintln!("{e}");
    format!("Failed to parse entry file '{}'", input_path.display())
  })?;
  *snapshot = snapshot::load_snapshot_data(&data, &input_path_str)?;
  project_namespaces.extend(snapshot.files.keys().cloned());

  snapshot.select_entry(cli_args.entry.as_deref())?;
  if cli_args.entry.is_some() && !calcit::quiet_tool_output() {
    println!("running entry: {}", snapshot.active_entry_name());
  }

  // Project-wide checks and fixes visit definitions outside the selected entry.
  let active_entry_modules = snapshot.active_entry()?.modules.clone();
  let required_module_target = match &cli_args.subcommand {
    Some(CalcitCommand::EmitWasi(options)) => snapshot::ModuleTarget::from_wasi_world(&options.world),
    Some(CalcitCommand::EmitWasm(_)) => Some(snapshot::ModuleTarget::Wasm),
    _ => snapshot.active_entry()?.target.map(snapshot::ModuleTarget::from_snapshot_target),
  };
  let mut module_paths = active_entry_modules.clone();
  if cli_args.all_defs
    || cli_args.include_tests
    || matches!(&cli_args.subcommand, Some(CalcitCommand::Fix(options)) if options.ns.is_none())
    || matches!(
      &cli_args.subcommand,
      Some(CalcitCommand::Analyze(analyze_cmd)) if matches!(analyze_cmd.subcommand, AnalyzeSubcommand::TypedIr(_))
    )
  {
    let mut entry_names = snapshot.entries.keys().cloned().collect::<Vec<_>>();
    entry_names.sort();
    for name in entry_names {
      let entry = snapshot.entries.get(&name).expect("entry name came from snapshot");
      for module_path in &entry.modules {
        if !module_paths.contains(module_path) {
          module_paths.push(module_path.clone());
        }
      }
    }
  }
  for module_path in &module_paths {
    let loaded = calcit::load_module_with_sources(module_path, base_dir, module_folder)?;
    if active_entry_modules.contains(module_path)
      && let Some(required) = required_module_target
      && !snapshot::ModuleTarget::supports(&loaded.snapshot.targets, required)
    {
      let declared = loaded
        .snapshot
        .targets
        .iter()
        .map(|target| format!(":{}", target.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
      return Err(format!(
        "[{}] module `{}` ({module_path}) declares `:targets` [{declared}], which does not support `:{}`",
        snapshot::MODULE_TARGET_INCOMPATIBLE_ERROR,
        loaded.snapshot.package,
        required.as_str()
      ));
    }
    merge_js_namespace_sources(js_namespace_sources, loaded.namespace_sources)?;
    calcit::merge_project_module_files(snapshot, &loaded.snapshot, module_path)?;
  }
  Ok(())
}

pub(crate) fn load_program_snapshot(cli_args: &ToplevelCalcit) -> Result<LoadedProgram, String> {
  let mut snapshot = snapshot::Snapshot::default();
  let mut project_namespaces: HashSet<String> = HashSet::new();

  let input_path = PathBuf::from(&cli_args.input);
  let base_dir = input_path.parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit::project_module_folder(base_dir);
  let mut js_namespace_sources: HashMap<String, calcit::JsNamespaceSource> = HashMap::new();
  if !calcit::quiet_tool_output() {
    eprintln!("{}", format!("project module folder: {}", module_folder.display()).dimmed());
  }

  let mut include_base_dir = base_dir.to_path_buf();
  if let Some(CalcitCommand::Eval(ref command)) = cli_args.subcommand {
    load_eval_snapshot(
      command,
      base_dir,
      &module_folder,
      &mut snapshot,
      &mut project_namespaces,
      &mut js_namespace_sources,
      &mut include_base_dir,
    )?;
  } else {
    load_project_snapshot(
      cli_args,
      &input_path,
      base_dir,
      &module_folder,
      &mut snapshot,
      &mut project_namespaces,
      &mut js_namespace_sources,
    )?;
  }

  register_project_js_namespace_sources(&mut js_namespace_sources, &snapshot, &project_namespaces, base_dir)?;
  apply_strict_feature_policy_defaults(&mut snapshot)?;
  let selected_entry = snapshot.active_entry()?.clone();
  let configured_run_mode = selected_entry.mode;
  let selected_entry_target = selected_entry.target;
  let watch_js = should_emit_js(&cli_args.subcommand, configured_run_mode)
    && match &cli_args.subcommand {
      Some(CalcitCommand::EmitJs(options)) => options.watch,
      _ => cli_args.watch,
    };
  let js_ffi_watch_files = if watch_js {
    collect_js_ffi_watch_files(&snapshot, &js_namespace_sources)?
  } else {
    HashSet::new()
  };
  codegen::emit_js::configure_js_namespace_sources(js_namespace_sources)?;
  let config_init = selected_entry.init_fn;
  let config_reload = selected_entry.reload_fn;
  let init_fn = cli_args.init_fn.as_deref().unwrap_or(&config_init);
  let reload_fn = cli_args.reload_fn.as_deref().unwrap_or(&config_reload);
  let (init_ns, init_def) = util::string::extract_ns_def(init_fn)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(reload_fn)?;
  let entries = ProgramEntries {
    init_fn: Arc::from(init_fn),
    reload_fn: Arc::from(reload_fn),
    init_def: init_def.into(),
    init_ns: init_ns.into(),
    reload_ns: reload_ns.into(),
    reload_def: reload_def.into(),
  };

  Ok(LoadedProgram {
    snapshot,
    project_namespaces,
    entries,
    configured_run_mode,
    selected_entry_target,
    js_ffi_watch_files,
    include_base_dir,
  })
}
