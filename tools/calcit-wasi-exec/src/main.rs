//! Experimental AOT-cached WASI script and `:entries` runner for Calcit.
//!
//! Zero external crate dependencies: shells out to `calcit` and `wasmtime` on PATH
//! (or `CALCIT_BIN` / `WASMTIME_BIN`) and caches precompiled `.cwasm` artifacts by
//! `(canonical_snapshot_path, entry)` + file mtime/size stamps.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RunnerConfig {
  snapshot: PathBuf,
  entry: Option<String>,
  dirs: Vec<String>,
  envs: Vec<String>,
  cache_dir: Option<PathBuf>,
  rebuild: bool,
  print_cache: bool,
  guest_args: Vec<String>,
}

fn usage_text() -> &'static str {
  "\
calcit-wasi-exec (experimental) — AOT-cached WASI runner for Calcit :entries & scripts

Usage:
  calcit-wasi-exec [options] [<snapshot.cirru>] [-- <args...>]
  calcit-wasi-exec <script.cirru> [args...]

Options:
  --entry <name>      Select a named entry in calcit.cirru (defaults to :default)
  --dir <path>        Mount a host directory into WASI guest (repeatable; defaults to '.')
  --env <K=V>         Forward an environment variable into WASI guest (repeatable)
  --cache-dir <dir>   Override AOT cache directory (env: CALCIT_WASI_CACHE_DIR)
  --rebuild           Force recompilation of the cached .cwasm artifact (env: CALCIT_WASI_REBUILD=1)
  --print-cache       Print resolved cache status and exit without running
  -h, --help          Show this help message

Environment:
  CALCIT_BIN          Override calcit binary path (default: calcit on PATH)
  WASMTIME_BIN        Override wasmtime binary path (default: wasmtime on PATH)
  CALCIT_WASI_DIR     Default guest directory when --dir is omitted (default: '.')
  CALCIT_WASI_CACHE_DIR  Default cache directory (default: ~/.cache/calcit-wasi-scripts)
  CALCIT_WASI_REBUILD Set to 1 to force recompilation"
}

fn parse_args<I>(args: I) -> Result<Option<RunnerConfig>, String>
where
  I: IntoIterator<Item = String>,
{
  let mut iter = args.into_iter();
  let mut snapshot: Option<PathBuf> = None;
  let mut entry: Option<String> = None;
  let mut dirs: Vec<String> = Vec::new();
  let mut envs: Vec<String> = Vec::new();
  let mut cache_dir: Option<PathBuf> = None;
  let mut rebuild = env::var("CALCIT_WASI_REBUILD")
    .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
    .unwrap_or(false);
  let mut print_cache = false;
  let mut guest_args: Vec<String> = Vec::new();

  while let Some(arg) = iter.next() {
    if snapshot.is_some() {
      if arg == "--" && guest_args.is_empty() {
        guest_args.extend(iter);
        break;
      }
      guest_args.push(arg);
      continue;
    }

    match arg.as_str() {
      "-h" | "--help" => return Ok(None),
      "--" => {
        guest_args.extend(iter);
        break;
      }
      "--entry" => {
        let val = iter.next().ok_or_else(|| "missing value for --entry".to_owned())?;
        entry = Some(val);
      }
      "--dir" => {
        let val = iter.next().ok_or_else(|| "missing value for --dir".to_owned())?;
        dirs.push(val);
      }
      "--env" => {
        let val = iter.next().ok_or_else(|| "missing value for --env".to_owned())?;
        envs.push(val);
      }
      "--cache-dir" => {
        let val = iter.next().ok_or_else(|| "missing value for --cache-dir".to_owned())?;
        cache_dir = Some(PathBuf::from(val));
      }
      "--rebuild" => rebuild = true,
      "--print-cache" => print_cache = true,
      other if other.starts_with("--entry=") => {
        entry = Some(other["--entry=".len()..].to_owned());
      }
      other if other.starts_with("--dir=") => {
        dirs.push(other["--dir=".len()..].to_owned());
      }
      other if other.starts_with("--env=") => {
        envs.push(other["--env=".len()..].to_owned());
      }
      other if other.starts_with("--cache-dir=") => {
        cache_dir = Some(PathBuf::from(&other["--cache-dir=".len()..]));
      }
      other if other.starts_with('-') => {
        return Err(format!("unknown option '{other}' (pass '--' before guest script flags)"));
      }
      other => {
        snapshot = Some(PathBuf::from(other));
      }
    }
  }

  let snapshot = snapshot.unwrap_or_else(|| PathBuf::from("calcit.cirru"));
  if dirs.is_empty() {
    let default_dir = env::var("CALCIT_WASI_DIR")
      .ok()
      .filter(|v| !v.trim().is_empty())
      .unwrap_or_else(|| ".".to_owned());
    dirs.push(default_dir);
  }

  Ok(Some(RunnerConfig {
    snapshot,
    entry,
    dirs,
    envs,
    cache_dir,
    rebuild,
    print_cache,
    guest_args,
  }))
}

fn fnv1a_hex(input: &str) -> String {
  let mut hash: u64 = 0xcbf29ce484222325;
  for byte in input.as_bytes() {
    hash ^= u64::from(*byte);
    hash = hash.wrapping_mul(0x100000001b3);
  }
  format!("{hash:016x}")
}

fn default_cache_dir() -> Result<PathBuf, String> {
  if let Ok(override_dir) = env::var("CALCIT_WASI_CACHE_DIR") {
    let trimmed = override_dir.trim();
    if !trimmed.is_empty() {
      return Ok(PathBuf::from(trimmed));
    }
  }
  let home = env::var("HOME")
    .or_else(|_| env::var("USERPROFILE"))
    .map_err(|_| "cannot determine cache directory: set CALCIT_WASI_CACHE_DIR or HOME".to_owned())?;
  Ok(PathBuf::from(home).join(".cache").join("calcit-wasi-scripts"))
}

fn resolve_executable(env_key: &str, default_name: &str) -> Result<PathBuf, String> {
  if let Ok(explicit) = env::var(env_key) {
    let trimmed = explicit.trim();
    if !trimmed.is_empty() {
      let path = PathBuf::from(trimmed);
      if path.is_file() {
        return Ok(path);
      }
      return Err(format!("{env_key} points to missing executable: {}", path.display()));
    }
  }
  let path_var = env::var_os("PATH").ok_or_else(|| format!("PATH is not set; cannot find '{default_name}'"))?;
  for dir in env::split_paths(&path_var) {
    let candidate = dir.join(default_name);
    if candidate.is_file() {
      return Ok(candidate);
    }
  }
  Err(format!(
    "executable '{default_name}' not found on PATH (install it or set {env_key})"
  ))
}

fn file_stamp(path: &Path) -> String {
  match fs::metadata(path) {
    Ok(meta) => {
      let secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
      format!("{}.{}:{}", secs.0, secs.1, meta.len())
    }
    Err(_) => "-".to_owned(),
  }
}

fn compute_stamp(snapshot_abs: &Path, calcit_bin: &Path, wasmtime_bin: &Path) -> String {
  let parent = snapshot_abs.parent().unwrap_or_else(|| Path::new("."));
  let deps_path = parent.join("deps.cirru");
  let lock_path = parent.join("caps.lock.cirru");
  format!(
    "v1|s={}|d={}|l={}|c={}|w={}",
    file_stamp(snapshot_abs),
    file_stamp(&deps_path),
    file_stamp(&lock_path),
    file_stamp(calcit_bin),
    file_stamp(wasmtime_bin),
  )
}

fn cache_slug(snapshot_abs: &Path, entry: Option<&str>) -> String {
  let entry_name = entry.unwrap_or("default");
  let raw_key = format!("{}::{}", snapshot_abs.display(), entry_name);
  let sanitized_entry: String = entry_name
    .chars()
    .map(|c| {
      if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
        c
      } else {
        '_'
      }
    })
    .collect();
  format!("{sanitized_entry}-{}", fnv1a_hex(&raw_key))
}

struct CachePaths {
  cache_dir: PathBuf,
  slug: String,
  cwasm: PathBuf,
  stamp: PathBuf,
}

fn build_cwasm(
  calcit_bin: &Path,
  wasmtime_bin: &Path,
  snapshot_abs: &Path,
  entry: Option<&str>,
  paths: &CachePaths,
  cur_stamp: &str,
) -> Result<(), String> {
  fs::create_dir_all(&paths.cache_dir).map_err(|e| format!("failed to create cache dir {}: {e}", paths.cache_dir.display()))?;
  let pid = process::id();
  let tmp_wasm = paths.cache_dir.join(format!("{}.{pid}.wasm", paths.slug));
  let tmp_cwasm = paths.cache_dir.join(format!("{}.{pid}.cwasm", paths.slug));

  let mut calcit_cmd = Command::new(calcit_bin);
  calcit_cmd.args(["wasi", "--boundary", "native"]);
  if let Some(entry_name) = entry {
    calcit_cmd.args(["--entry", entry_name]);
  }
  calcit_cmd.arg("--output").arg(&tmp_wasm).arg(snapshot_abs);
  calcit_cmd.stdout(Stdio::null());

  let calcit_status = calcit_cmd
    .status()
    .map_err(|e| format!("failed to invoke {}: {e}", calcit_bin.display()))?;
  if !calcit_status.success() {
    let _ = fs::remove_file(&tmp_wasm);
    return Err(format!("`calcit wasi --boundary native` exited with status {calcit_status}"));
  }

  let wasmtime_status = Command::new(wasmtime_bin)
    .arg("compile")
    .arg("-o")
    .arg(&tmp_cwasm)
    .arg(&tmp_wasm)
    .status()
    .map_err(|e| format!("failed to invoke {}: {e}", wasmtime_bin.display()))?;
  let _ = fs::remove_file(&tmp_wasm);
  if !wasmtime_status.success() {
    let _ = fs::remove_file(&tmp_cwasm);
    return Err(format!("`wasmtime compile` exited with status {wasmtime_status}"));
  }

  fs::rename(&tmp_cwasm, &paths.cwasm)
    .map_err(|e| format!("failed to move {} into {}: {e}", tmp_cwasm.display(), paths.cwasm.display()))?;
  fs::write(&paths.stamp, cur_stamp).map_err(|e| format!("failed to write cache stamp {}: {e}", paths.stamp.display()))?;
  Ok(())
}

fn run(cfg: RunnerConfig) -> Result<(), String> {
  let snapshot_abs = fs::canonicalize(&cfg.snapshot).map_err(|e| format!("snapshot '{}' not found: {e}", cfg.snapshot.display()))?;
  let calcit_bin = resolve_executable("CALCIT_BIN", "calcit")?;
  let wasmtime_bin = resolve_executable("WASMTIME_BIN", "wasmtime")?;
  let cache_dir = match cfg.cache_dir {
    Some(dir) => dir,
    None => default_cache_dir()?,
  };

  let slug = cache_slug(&snapshot_abs, cfg.entry.as_deref());
  let paths = CachePaths {
    cwasm: cache_dir.join(format!("{slug}.cwasm")),
    stamp: cache_dir.join(format!("{slug}.stamp")),
    cache_dir,
    slug,
  };
  let cur_stamp = compute_stamp(&snapshot_abs, &calcit_bin, &wasmtime_bin);

  let is_warm = !cfg.rebuild && paths.cwasm.is_file() && fs::read_to_string(&paths.stamp).map(|old| old == cur_stamp).unwrap_or(false);

  if cfg.print_cache {
    println!("snapshot: {}", snapshot_abs.display());
    println!("entry: {}", cfg.entry.as_deref().unwrap_or("default"));
    println!("cwasm: {}", paths.cwasm.display());
    println!("status: {}", if is_warm { "hit" } else { "miss" });
    return Ok(());
  }

  if !is_warm {
    build_cwasm(&calcit_bin, &wasmtime_bin, &snapshot_abs, cfg.entry.as_deref(), &paths, &cur_stamp)?;
  }

  let mut cmd = Command::new(&wasmtime_bin);
  cmd.args(["run", "--allow-precompiled"]);
  for dir in &cfg.dirs {
    cmd.arg(format!("--dir={dir}"));
  }
  for kv in &cfg.envs {
    cmd.arg(format!("--env={kv}"));
  }
  cmd.arg(&paths.cwasm);
  if !cfg.guest_args.is_empty() {
    cmd.arg("--");
    cmd.args(&cfg.guest_args);
  }

  #[cfg(unix)]
  {
    use std::os::unix::process::CommandExt;
    let err = cmd.exec();
    Err(format!("failed to exec {}: {err}", wasmtime_bin.display()))
  }

  #[cfg(not(unix))]
  {
    let status = cmd.status().map_err(|e| format!("failed to run {}: {e}", wasmtime_bin.display()))?;
    process::exit(status.code().unwrap_or(1));
  }
}

fn main() {
  match parse_args(env::args().skip(1)) {
    Ok(None) => {
      println!("{}", usage_text());
    }
    Ok(Some(cfg)) => {
      if let Err(err) = run(cfg) {
        eprintln!("calcit-wasi-exec: {err}");
        process::exit(1);
      }
    }
    Err(err) => {
      eprintln!("calcit-wasi-exec: {err}");
      eprintln!("Run `calcit-wasi-exec --help` for usage.");
      process::exit(2);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
  }

  #[test]
  fn parses_entry_mode_with_default_snapshot_and_guest_args() {
    let cfg = parse_args(s(&["--entry", "export-csv", "--dir", "/tmp", "--", "--limit", "50"]))
      .unwrap()
      .unwrap();
    assert_eq!(cfg.snapshot, PathBuf::from("calcit.cirru"));
    assert_eq!(cfg.entry.as_deref(), Some("export-csv"));
    assert_eq!(cfg.dirs, vec!["/tmp".to_owned()]);
    assert_eq!(cfg.guest_args, vec!["--limit".to_owned(), "50".to_owned()]);
  }

  #[test]
  fn parses_standalone_script_mode_like_shebang() {
    let cfg = parse_args(s(&["bench.cirru", "32", "--verbose"])).unwrap().unwrap();
    assert_eq!(cfg.snapshot, PathBuf::from("bench.cirru"));
    assert_eq!(cfg.entry, None);
    assert_eq!(cfg.guest_args, vec!["32".to_owned(), "--verbose".to_owned()]);
  }

  #[test]
  fn parses_equals_flags_and_print_cache() {
    let cfg = parse_args(s(&["--entry=sync", "--env=MODE=dry", "--rebuild", "--print-cache", "custom.cirru"]))
      .unwrap()
      .unwrap();
    assert_eq!(cfg.snapshot, PathBuf::from("custom.cirru"));
    assert_eq!(cfg.entry.as_deref(), Some("sync"));
    assert_eq!(cfg.envs, vec!["MODE=dry".to_owned()]);
    assert!(cfg.rebuild);
    assert!(cfg.print_cache);
  }

  #[test]
  fn cache_slug_differs_across_entries() {
    let path = Path::new("/tmp/project/calcit.cirru");
    let a = cache_slug(path, Some("task-a"));
    let b = cache_slug(path, Some("task-b"));
    assert_ne!(a, b);
    assert!(a.starts_with("task-a-"));
    assert!(b.starts_with("task-b-"));
  }

  #[test]
  fn rejects_unknown_flag_before_snapshot() {
    let err = parse_args(s(&["--unknown"])).unwrap_err();
    assert!(err.contains("unknown option"));
  }
}
