//! `calcit docs check-md` handler and in-process snippet evaluation.

use colored::Colorize;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};

use calcit_core::ProgramEntries;
use calcit_core::calcit::LocatedWarning;
use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner;
use calcit_core::snapshot;
use calcit_core::util;

use crate::cli_handlers::stdout::{cli_print as print, cli_println as println};

/// Check mode for a cirru code block in markdown.
///
/// - `cirru`          -> Run: parse + preprocess + eval
/// - `cirru.no-run`   -> NoRun: parse + preprocess (type-check), skip eval
/// - `cirru.no-cli`   -> NoCli: parse + preprocess only
/// - `cirru.no-check` -> NoCheck: parse only (syntax validation)
/// - `cirru.edn`      -> Edn: parse as EDN data (e.g. schema/config snippets), not Calcit code
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum CirruCheckMode {
  Run,
  NoRun,
  NoCli,
  NoCheck,
  Edn,
}

pub(super) fn cirru_fence_mode(fence: &str) -> Option<CirruCheckMode> {
  match fence {
    "```cirru" => Some(CirruCheckMode::Run),
    "```cirru.no-run" => Some(CirruCheckMode::NoRun),
    "```cirru.no-check" => Some(CirruCheckMode::NoCheck),
    "```cirru.cli" => Some(CirruCheckMode::NoCli),
    "```cirru.edn" => Some(CirruCheckMode::Edn),
    _ => None,
  }
}

impl std::fmt::Display for CirruCheckMode {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      CirruCheckMode::Run => write!(f, "run"),
      CirruCheckMode::NoRun => write!(f, "no-run"),
      CirruCheckMode::NoCli => write!(f, "no-cli"),
      CirruCheckMode::NoCheck => write!(f, "no-check"),
      CirruCheckMode::Edn => write!(f, "edn"),
    }
  }
}

/// Extract cirru code blocks from markdown content.
/// Recognizes:  ```cirru  ```cirru.no-run  ```cirru.no-cli  ```cirru.no-check  ```cirru.edn
/// Returns (line_number, check_mode, code_content) triples.
pub(super) fn extract_cirru_blocks(content: &str) -> Vec<(usize, CirruCheckMode, String)> {
  let mut blocks = Vec::new();
  let mut in_block = false;
  let mut in_non_cirru_block = false;
  let mut block_start_line = 0;
  let mut block_mode = CirruCheckMode::Run;
  let mut block_lines: Vec<&str> = Vec::new();

  for (idx, line) in content.lines().enumerate() {
    let trimmed = line.trim();
    if !in_block && !in_non_cirru_block && trimmed.starts_with("```") {
      if trimmed == "```cirru" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::Run;
        block_lines.clear();
      } else if trimmed == "```cirru.no-run" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::NoRun;
        block_lines.clear();
      } else if trimmed == "```cirru.no-check" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::NoCheck;
        block_lines.clear();
      } else if trimmed == "```cirru.cli" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::NoCli;
        block_lines.clear();
      } else if trimmed == "```cirru.edn" {
        in_block = true;
        block_start_line = idx + 1;
        block_mode = CirruCheckMode::Edn;
        block_lines.clear();
      } else {
        in_non_cirru_block = true;
      }
    } else if (in_block || in_non_cirru_block) && trimmed == "```" {
      if in_block && !block_lines.is_empty() {
        blocks.push((block_start_line, block_mode, block_lines.join("\n")));
      }
      in_block = false;
      in_non_cirru_block = false;
    } else if in_block {
      block_lines.push(line);
    }
  }

  blocks
}

fn ensure_runtime_initialized() {
  static RUNTIME_INIT: Once = Once::new();
  RUNTIME_INIT.call_once(|| {
    calcit_core::builtins::effects::init_effects_states();
    #[cfg(not(target_arch = "wasm32"))]
    crate::injection::inject_platform_apis();
  });
}

pub(super) fn collect_check_md_module_paths(entry: &str, deps: &[String]) -> Result<Vec<String>, String> {
  let snapshot = load_entry_snapshot_for_check_md(entry)?;
  let entry_path = PathBuf::from(entry);
  let base_dir = entry_path.parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let mut explicit = snapshot.active_entry()?.modules.clone();
  explicit.extend(deps.iter().cloned());
  calcit_core::resolve_effective_module_paths(&explicit, base_dir, &module_folder, false)
}

pub(crate) fn load_entry_snapshot_for_check_md(entry: &str) -> Result<snapshot::Snapshot, String> {
  let resolved_entry = Path::new(entry);
  calcit_core::validate_snapshot_path(resolved_entry)?;
  let mut content =
    fs::read_to_string(resolved_entry).map_err(|e| format!("Failed to read entry file '{}': {e}", resolved_entry.display()))?;
  util::string::strip_shebang(&mut content);
  let data = cirru_edn::parse(&content).map_err(|e| format!("Failed to parse entry file '{}': {e}", resolved_entry.display()))?;
  snapshot::load_snapshot_data(&data, &resolved_entry.display().to_string())
}

fn load_shared_files_for_check_md(entry: &str, deps: &[String]) -> Result<HashMap<String, snapshot::FileInSnapShot>, String> {
  ensure_runtime_initialized();

  let entry_path = PathBuf::from(entry);
  let base_dir = entry_path.parent().unwrap_or_else(|| Path::new("."));
  let module_folder = calcit_core::project_module_folder(base_dir);
  let module_paths = collect_check_md_module_paths(entry, deps)?;

  let mut shared_files: HashMap<String, snapshot::FileInSnapShot> = HashMap::new();

  for module_path in &module_paths {
    let module_data = calcit_core::load_module(module_path, base_dir, &module_folder)?;
    for (k, v) in &module_data.files {
      if let Some(existing) = shared_files.get(k) {
        if existing == v {
          continue;
        }
        return Err(format!(
          "namespace `{k}` conflicts with existing content when loading module `{module_path}`"
        ));
      }
      shared_files.insert(k.to_owned(), v.to_owned());
    }
  }

  for (k, v) in &calcit_core::core_snapshot()?.files {
    shared_files.insert(k.clone(), v.clone());
  }

  Ok(shared_files)
}

fn build_entries_from_snapshot(snapshot: &snapshot::Snapshot) -> Result<ProgramEntries, String> {
  let selected_entry = snapshot.active_entry()?;
  let config_init = selected_entry.init_fn.to_string();
  let config_reload = selected_entry.reload_fn.to_string();
  let (init_ns, init_def) = util::string::extract_ns_def(&config_init)?;
  let (reload_ns, reload_def) = util::string::extract_ns_def(&config_reload)?;

  Ok(ProgramEntries {
    init_fn: Arc::from(config_init),
    reload_fn: Arc::from(config_reload),
    init_def: Arc::from(init_def),
    init_ns: Arc::from(init_ns),
    reload_ns: Arc::from(reload_ns),
    reload_def: Arc::from(reload_def),
  })
}

fn prepare_program_for_snippet(
  entry: &str,
  shared_files: &HashMap<String, snapshot::FileInSnapShot>,
  code: &str,
) -> Result<ProgramEntries, String> {
  ensure_runtime_initialized();

  // `check-md` runs many snippets in one process; clear stale runtime/compiled
  // state so each block is evaluated from the freshly built app.main snapshot.
  program::clear_runtime_caches_for_reload(Arc::from("app.main"), Arc::from("app.main"), true)?;

  let mut snapshot = load_entry_snapshot_for_check_md(entry).map_err(|e| format!("check-md: failed to load entry `{entry}`: {e}"))?;
  let mut project_namespaces = snapshot.files.keys().cloned().collect::<HashSet<_>>();
  let main_file = snapshot::create_file_from_snippet(code)?;

  for (k, v) in shared_files {
    snapshot.files.insert(k.to_owned(), v.to_owned());
  }
  // Insert snippet last so loaded modules cannot overwrite the markdown block under test.
  snapshot.files.insert(String::from("app.main"), main_file);
  project_namespaces.insert(String::from("app.main"));
  runner::preprocess::set_project_namespaces(&project_namespaces);

  let base_dir = Path::new(entry).parent().unwrap_or_else(|| Path::new("."));
  program::configure_include_base_dir(Some(base_dir.to_path_buf()));
  {
    let mut prgm = program::PROGRAM_CODE_DATA.write().map_err(|_| "open program data".to_string())?;
    *prgm = program::extract_program_data(&snapshot)?;
  }

  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);
  runner::preprocess::ensure_ns_def_compiled(
    calcit_core::calcit::CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    check_warnings,
    &CallStackList::default(),
  )
  .map_err(|e| e.msg)?;

  let mut entries = build_entries_from_snapshot(&snapshot)?;
  // Snippet is always mounted at `app.main`; override the project's init/reload
  // entries so run_eval_in_process calls app.main/main! rather than the project
  // entry (which may require JS-only APIs, a running server, etc.).
  entries.init_ns = Arc::from("app.main");
  entries.init_def = Arc::from("main!");
  entries.init_fn = Arc::from("|app.main/main!");
  entries.reload_fn = Arc::from("|app.main/reload!");
  entries.reload_ns = Arc::from("app.main");
  entries.reload_def = Arc::from("reload!");
  Ok(entries)
}

fn run_check_only_in_process(entries: &ProgramEntries) -> Result<(), String> {
  let check_warnings: &RefCell<Vec<LocatedWarning>> = &RefCell::new(vec![]);

  let compile_entry_def = |ns: &Arc<str>, def: &Arc<str>| {
    runner::preprocess::ensure_ns_def_compiled(ns, def, check_warnings, &CallStackList::default()).map_err(|failure| failure.msg)
  };

  // `prepare_program_for_snippet` always injects the markdown block as `app.main`.
  // Prefer checking those defs so entry init/reload from the loaded project do not
  // shadow snippet validation when they compile successfully.
  let snippet_targets: Vec<(Arc<str>, Arc<str>)> = {
    let program_data = program::PROGRAM_CODE_DATA.read().map_err(|_| "open program data".to_string())?;
    program_data
      .get("app.main")
      .map(|file_data| {
        file_data
          .defs
          .keys()
          .map(|def_name| (Arc::from("app.main"), def_name.to_owned()))
          .collect()
      })
      .unwrap_or_default()
  };

  if !snippet_targets.is_empty() {
    for (ns_name, def_name) in snippet_targets {
      compile_entry_def(&ns_name, &def_name).map_err(|e| format!("compile {ns_name}/{def_name}: {e}"))?;
    }
  } else {
    let entry_check =
      compile_entry_def(&entries.init_ns, &entries.init_def).and_then(|_| compile_entry_def(&entries.reload_ns, &entries.reload_def));

    if let Err(entry_err) = entry_check {
      if entry_err.contains("unknown ns/def in program") {
        let targets: Vec<(Arc<str>, Arc<str>)> = {
          let program_data = program::PROGRAM_CODE_DATA.read().map_err(|_| "open program data".to_string())?;
          let mut pairs: Vec<(Arc<str>, Arc<str>)> = Vec::new();
          for (ns_name, file_data) in &*program_data {
            if ns_name.starts_with("app.") {
              for def_name in file_data.defs.keys() {
                pairs.push((ns_name.to_owned(), def_name.to_owned()));
              }
            }
          }
          pairs
        };

        if targets.is_empty() {
          return Err(entry_err);
        }

        for (ns_name, def_name) in targets {
          compile_entry_def(&ns_name, &def_name)?;
        }
      } else {
        return Err(entry_err);
      }
    }
  }

  let warnings = check_warnings.borrow();
  if !warnings.is_empty() {
    let mut lines = vec![format!("Errors: ({} errors)", warnings.len())];
    lines.extend(warnings.iter().map(|w| w.to_string()));
    return Err(lines.join("\n"));
  }

  Ok(())
}

fn run_eval_in_process(entries: &ProgramEntries) -> Result<(), String> {
  match calcit_core::run_program_with_docs(entries.init_ns.to_owned(), entries.init_def.to_owned(), &[]) {
    Ok(_) => Ok(()),
    Err(e) => {
      let mut lines: Vec<String> = vec![];
      if !e.warnings.is_empty() {
        lines.push(format!("Errors: ({} errors)", e.warnings.len()));
        lines.extend(e.warnings.iter().map(|w| w.to_string()));
      }
      lines.push(format!("Error: {}", e.msg));
      Err(lines.join("\n"))
    }
  }
}

fn run_parse_only_in_process(code: &str) -> Result<(), String> {
  cirru_parser::parse(code)
    .map(|_| ())
    .map_err(|e| format!("Error: Failed to parse code snippet: {e}"))
}

pub(super) fn run_edn_parse_only(code: &str) -> Result<(), String> {
  cirru_edn::parse(code)
    .map(|_| ())
    .map_err(|e| format!("Error: Failed to parse code snippet as EDN: {e}"))
}

struct QuietToolOutputGuard {
  previous: bool,
}

impl QuietToolOutputGuard {
  fn new(enabled: bool) -> Option<Self> {
    if enabled {
      let previous = calcit_core::quiet_tool_output();
      calcit_core::set_quiet_tool_output(true);
      Some(Self { previous })
    } else {
      None
    }
  }
}

impl Drop for QuietToolOutputGuard {
  fn drop(&mut self) {
    calcit_core::set_quiet_tool_output(self.previous);
  }
}

pub(super) fn handle_check_md(file_path: &str, entry: &str, deps: &[String], quiet: bool, failures_only: bool) -> Result<(), String> {
  let content = fs::read_to_string(file_path).map_err(|e| format!("Failed to read file '{file_path}': {e}"))?;

  let blocks = extract_cirru_blocks(&content);

  if blocks.is_empty() {
    if !quiet && !failures_only {
      println!("{}", "No cirru code blocks found in the file.".yellow());
    }
    return Ok(());
  }

  let requires_calcit_context = blocks.iter().any(|(_, mode, _)| *mode != CirruCheckMode::Edn);
  if requires_calcit_context && !Path::new(entry).exists() {
    return Err(format!(
      "Snapshot file '{entry}' not found. Use --snapshot <file> to select an existing .cirru evaluation context."
    ));
  }

  // Always suppress tool output during check-md to avoid noise
  let _quiet_guard = QuietToolOutputGuard::new(true);
  let shared_files = if requires_calcit_context {
    load_shared_files_for_check_md(entry, deps)?
  } else {
    HashMap::new()
  };

  let mut passed = 0;
  let mut failed = 0;
  let total = blocks.len();
  let _run_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::Run).count();
  let _no_run_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::NoRun).count();
  let _no_cli_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::NoCli).count();
  let _no_check_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::NoCheck).count();
  let _edn_count = blocks.iter().filter(|(_, mode, _)| *mode == CirruCheckMode::Edn).count();
  let mut failure_details = String::new();

  for (line_num, mode, code) in &blocks {
    let preview: String = code.lines().next().unwrap_or("").chars().take(60).collect();
    let preview_suffix = if code.lines().count() > 1 || preview.len() >= 60 {
      "..."
    } else {
      ""
    };

    let mode_label = match mode {
      CirruCheckMode::Run => "",
      CirruCheckMode::NoRun => "[no-run] ",
      CirruCheckMode::NoCli => "[cli] ",
      CirruCheckMode::NoCheck => "[no-check] ",
      CirruCheckMode::Edn => "[edn] ",
    };

    let check_result = match mode {
      CirruCheckMode::Run => prepare_program_for_snippet(entry, &shared_files, code).and_then(|entries| run_eval_in_process(&entries)),
      CirruCheckMode::NoRun | CirruCheckMode::NoCli => {
        prepare_program_for_snippet(entry, &shared_files, code).and_then(|entries| run_check_only_in_process(&entries))
      }
      CirruCheckMode::NoCheck => run_parse_only_in_process(code),
      CirruCheckMode::Edn => run_edn_parse_only(code),
    };

    if check_result.is_ok() {
      passed += 1;
    } else {
      failed += 1;
      let stderr = check_result
        .as_ref()
        .err()
        .cloned()
        .unwrap_or_else(|| "Error: Unknown error".to_string());
      failure_details.push_str(&format!(
        "  {} L{}: {}{}{}\n",
        "✗".red(),
        format!("{line_num}").yellow(),
        mode_label,
        preview,
        preview_suffix
      ));
      for line in stderr.lines() {
        if !line.trim().is_empty() {
          failure_details.push_str(&format!("    {}\n", line.red()));
        }
      }
    }
  }

  if !quiet && !failures_only {
    // One-line per file summary for success, detailed for failures
    if failed == 0 && !quiet {
      println!("{}  {} blocks, {} passed  {}", file_path.cyan(), total, passed, "✓".green());
    }
  }

  if failed > 0 {
    if !failures_only {
      println!(
        "{}  {} blocks, {} passed, {} failed  {}",
        file_path.cyan(),
        total,
        passed,
        failed,
        "✗".red()
      );
    } else {
      // In failures-only mode, just print the file name and failure details
      println!("{}  {} blocks, {} passed, {} failed", file_path.cyan(), total, passed, failed);
    }
    print!("{failure_details}");
  }

  let summary = format!("Results: {total} blocks, {passed} passed, {failed} failed");
  if failed > 0 {
    if !quiet && !failures_only {
      println!("{}", summary.red().bold());
    }
    Err(format!("check-md failed: {summary}\n{failure_details}"))
  } else if quiet || failures_only {
    Ok(())
  } else {
    println!("{}", summary.green().bold());
    Ok(())
  }
}
