//! Transparent Native host bridge for `defwasm-import` via the optional
//! `calcit_wasmtime` dynamic library.
//!
//! Keeps `calcit` free of any compile-time `wasmtime` or `calcit-wasm` dependency:
//! when a `calcit_wasmtime` host dylib is present, `:wasi-components` mappings
//! from project and module `deps.cirru` manifests are routed through
//! `call_dylib_edn(..., "call_component", ...)`. When no host dylib is found,
//! no bridge is installed and `defwasm-import` continues to fail with
//! `E_WASM_IMPORT_UNBOUND`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Component as PathComponent, Path, PathBuf};
use std::sync::Arc;

use calcit_core::WasmImportHostBridgeGuard;
use calcit_core::calcit::{Calcit, CalcitList};
use calcit_core::call_stack::CallStackList;
use cirru_edn::Edn;

/// Environment variable pointing to an explicit `calcit_wasmtime` dynamic library.
pub const CALCIT_WASI_HOST_DYLIB_ENV: &str = "CALCIT_WASI_HOST_DYLIB";

fn calcit_wasmtime_dylib_filename() -> &'static str {
  #[cfg(target_os = "macos")]
  {
    "libcalcit_wasmtime.dylib"
  }
  #[cfg(target_os = "windows")]
  {
    "calcit_wasmtime.dll"
  }
  #[cfg(not(any(target_os = "macos", target_os = "windows")))]
  {
    "libcalcit_wasmtime.so"
  }
}

fn user_home_dir() -> Option<PathBuf> {
  std::env::var_os("HOME")
    .or_else(|| std::env::var_os("USERPROFILE"))
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
}

fn project_dir_from_snapshot(snapshot_path: &str) -> PathBuf {
  let path = Path::new(snapshot_path);
  if path.is_dir() {
    return path.to_path_buf();
  }
  match path.parent() {
    Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
    _ => PathBuf::from("."),
  }
}

/// Safely resolve a relative `:component` path under `module_root`, rejecting
/// absolute paths, parent-directory (`..`) traversal, and symlink escapes.
fn resolve_safe_relative_component_path(module_root: &Path, rel_path: &str, deps_path: &Path) -> Result<PathBuf, String> {
  let trimmed = rel_path.trim();
  if trimmed.is_empty() {
    return Err(format!("empty `:component` path in {}", deps_path.display()));
  }
  let candidate = Path::new(trimmed);
  if candidate.is_absolute() {
    return Err(format!(
      "`:component` path `{trimmed}` in {} must be relative to the module root",
      deps_path.display()
    ));
  }
  for comp in candidate.components() {
    match comp {
      PathComponent::Normal(_) | PathComponent::CurDir => {}
      PathComponent::ParentDir | PathComponent::RootDir | PathComponent::Prefix(_) => {
        return Err(format!(
          "`:component` path `{trimmed}` in {} must not escape the module root",
          deps_path.display()
        ));
      }
    }
  }
  let effective_root = if module_root.as_os_str().is_empty() {
    Path::new(".")
  } else {
    module_root
  };
  let joined = effective_root.join(candidate);
  if joined.exists() {
    let canon_root =
      fs::canonicalize(effective_root).map_err(|e| format!("failed to canonicalize module root {}: {e}", effective_root.display()))?;
    let canon_target = fs::canonicalize(&joined).map_err(|e| format!("failed to canonicalize component {}: {e}", joined.display()))?;
    if !canon_target.starts_with(&canon_root) {
      return Err(format!(
        "`:component` path `{trimmed}` in {} resolves outside the module root",
        deps_path.display()
      ));
    }
    return Ok(canon_target);
  }
  Ok(joined)
}

/// Parse `:wasi-components` entries from `<module_root>/deps.cirru`.
///
/// Supports both map shape (`{ "ns:pkg/iface@ver" { :component "rel.wasm" } }` or
/// bare string path) and list shape (`[{ :interface "..." :component "rel.wasm" }]`).
pub(crate) fn discover_wasi_components_from_deps(module_root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
  let effective_root = if module_root.as_os_str().is_empty() {
    Path::new(".")
  } else {
    module_root
  };
  let deps_path = effective_root.join("deps.cirru");
  if !deps_path.is_file() {
    return Ok(BTreeMap::new());
  }
  let content = fs::read_to_string(&deps_path).map_err(|e| format!("failed to read {}: {e}", deps_path.display()))?;
  let data = cirru_edn::parse(&content).map_err(|e| format!("failed to parse {}: {e}", deps_path.display()))?;
  let deps = data
    .view_map()
    .map_err(|e| format!("invalid manifest {}: {e}", deps_path.display()))?;

  let mut out = BTreeMap::new();
  match deps.get_or_nil("wasi-components") {
    Edn::Nil => Ok(out),
    Edn::Map(entries) => {
      for (key, val) in &entries.0 {
        let Edn::Str(iface) = key else {
          return Err(format!(
            "invalid `:wasi-components` key `{key}` in {}; expected WIT interface string",
            deps_path.display()
          ));
        };
        let iface_trimmed = iface.trim();
        if iface_trimmed.is_empty() {
          return Err(format!("invalid `:wasi-components` empty interface key in {}", deps_path.display()));
        }
        let rel_path: String = match val {
          Edn::Str(path) => path.to_string(),
          Edn::Map(_) => {
            let entry_view = val.view_map().map_err(|e| {
              format!(
                "invalid `:wasi-components` entry for `{iface_trimmed}` in {}: {e}",
                deps_path.display()
              )
            })?;
            match entry_view.get_or_nil("component") {
              Edn::Str(path) => path.to_string(),
              other => {
                return Err(format!(
                  "`:wasi-components` entry `{iface_trimmed}` in {} must specify string `:component`, got {other}",
                  deps_path.display()
                ));
              }
            }
          }
          other => {
            return Err(format!(
              "invalid `:wasi-components` value for `{iface_trimmed}` in {}; expected map with `:component` or string path, got {other}",
              deps_path.display()
            ));
          }
        };
        let resolved = resolve_safe_relative_component_path(effective_root, &rel_path, &deps_path)?;
        out.insert(iface_trimmed.to_owned(), resolved);
      }
      Ok(out)
    }
    Edn::List(items) => {
      for item in &items.0 {
        let entry_view = item
          .view_map()
          .map_err(|e| format!("invalid `:wasi-components` list entry in {}: {e}", deps_path.display()))?;
        let Edn::Str(iface) = entry_view.get_or_nil("interface") else {
          return Err(format!(
            "`:wasi-components` list entry in {} must specify string `:interface`",
            deps_path.display()
          ));
        };
        let iface_trimmed = iface.trim();
        if iface_trimmed.is_empty() {
          return Err(format!(
            "`:wasi-components` list entry in {} has empty `:interface`",
            deps_path.display()
          ));
        }
        let Edn::Str(rel_path) = entry_view.get_or_nil("component") else {
          return Err(format!(
            "`:wasi-components` list entry `{iface_trimmed}` in {} must specify string `:component`",
            deps_path.display()
          ));
        };
        let resolved = resolve_safe_relative_component_path(effective_root, &rel_path, &deps_path)?;
        out.insert(iface_trimmed.to_owned(), resolved);
      }
      Ok(out)
    }
    other => Err(format!(
      "invalid `:wasi-components` in {}; expected a map or list, got {other}",
      deps_path.display()
    )),
  }
}

/// Extract safe module directory names referenced in `<project_dir>/deps.cirru` `:dependencies`.
fn dependency_module_names_from_deps(project_dir: &Path) -> Vec<String> {
  let deps_path = project_dir.join("deps.cirru");
  let Ok(content) = fs::read_to_string(&deps_path) else {
    return Vec::new();
  };
  let Ok(data) = cirru_edn::parse(&content) else {
    return Vec::new();
  };
  let Ok(deps) = data.view_map() else {
    return Vec::new();
  };
  let Edn::Map(dep_entries) = deps.get_or_nil("dependencies") else {
    return Vec::new();
  };
  let mut names = Vec::new();
  for key in dep_entries.0.keys() {
    let raw = match key {
      Edn::Str(s) => s.as_ref(),
      Edn::Tag(t) => t.ref_str(),
      _ => continue,
    };
    let folder = raw.rsplit('/').next().unwrap_or(raw).trim();
    if folder.is_empty() || folder == "." || folder == ".." || folder.contains('\\') {
      continue;
    }
    names.push(folder.to_owned());
  }
  names.sort();
  names.dedup();
  names
}

/// Discover `:wasi-components` across global dependencies, local `.calcit/modules/*`,
/// and the project root `deps.cirru` (with project-local entries taking precedence).
pub(crate) fn discover_wasi_components_for_project(
  project_dir: &Path,
  home_dir: Option<&Path>,
) -> Result<BTreeMap<String, PathBuf>, String> {
  let effective_dir = if project_dir.as_os_str().is_empty() {
    Path::new(".")
  } else {
    project_dir
  };
  let mut merged = BTreeMap::new();

  // 1. Global `~/.config/calcit/modules/<dep>/deps.cirru` for dependencies listed in project `deps.cirru`.
  if let Some(home) = home_dir {
    let global_modules = home.join(".config/calcit/modules");
    if global_modules.is_dir() {
      for dep_name in dependency_module_names_from_deps(effective_dir) {
        let mod_dir = global_modules.join(&dep_name);
        if mod_dir.is_dir() {
          for (iface, path) in discover_wasi_components_from_deps(&mod_dir)? {
            merged.insert(iface, path);
          }
        }
      }
    }
  }

  // 2. Project-local `<project_dir>/.calcit/modules/*/deps.cirru`.
  let local_modules = effective_dir.join(".calcit/modules");
  if local_modules.is_dir()
    && let Ok(read_dir) = fs::read_dir(&local_modules)
  {
    let mut mod_dirs: Vec<PathBuf> = read_dir
      .filter_map(|entry| entry.ok().map(|e| e.path()))
      .filter(|path| path.is_dir())
      .collect();
    mod_dirs.sort();
    for mod_dir in mod_dirs {
      for (iface, path) in discover_wasi_components_from_deps(&mod_dir)? {
        merged.insert(iface, path);
      }
    }
  }

  // 3. Project root `<project_dir>/deps.cirru` (highest precedence).
  for (iface, path) in discover_wasi_components_from_deps(effective_dir)? {
    merged.insert(iface, path);
  }

  Ok(merged)
}

/// Locate the optional `calcit_wasmtime` host dylib with explicit overrides for testing.
pub(crate) fn locate_wasi_host_dylib_with(
  project_dir: &Path,
  env_override: Option<&OsStr>,
  home_dir: Option<&Path>,
) -> Option<PathBuf> {
  if let Some(raw) = env_override
    && !raw.is_empty()
  {
    let path = PathBuf::from(raw);
    if path.is_file() {
      return Some(path);
    }
  }

  let effective_dir = if project_dir.as_os_str().is_empty() {
    Path::new(".")
  } else {
    project_dir
  };
  let libname = calcit_wasmtime_dylib_filename();

  let local_candidate = effective_dir.join(".calcit/modules/calcit_wasmtime/dylibs").join(libname);
  if local_candidate.is_file() {
    return Some(local_candidate);
  }

  if let Some(home) = home_dir {
    let global_candidate = home.join(".config/calcit/modules/calcit_wasmtime/dylibs").join(libname);
    if global_candidate.is_file() {
      return Some(global_candidate);
    }
  }

  None
}

/// Install a Native `defwasm-import` host bridge backed by `calcit_wasmtime` for
/// the project containing `snapshot_path`, if a host dylib is available.
///
/// Returns `None` when no host dylib is found so `defwasm-import` continues to
/// report `E_WASM_IMPORT_UNBOUND`.
pub fn install_wasi_component_host_bridge_for_snapshot(snapshot_path: &str) -> Option<WasmImportHostBridgeGuard> {
  let project_dir = project_dir_from_snapshot(snapshot_path);
  let env_override = std::env::var_os(CALCIT_WASI_HOST_DYLIB_ENV);
  let home_dir = user_home_dir();
  install_wasi_component_host_bridge_with(&project_dir, env_override.as_deref(), home_dir.as_deref())
}

pub(crate) fn install_wasi_component_host_bridge_with(
  project_dir: &Path,
  env_override: Option<&OsStr>,
  home_dir: Option<&Path>,
) -> Option<WasmImportHostBridgeGuard> {
  let dylib_path = locate_wasi_host_dylib_with(project_dir, env_override, home_dir)?;
  let dylib_path_str: Arc<str> = Arc::from(dylib_path.to_string_lossy().as_ref());
  let discovered = Arc::new(discover_wasi_components_for_project(project_dir, home_dir));

  let bridge = Arc::new(move |interface: &str, symbol: &str, args: &[Calcit]| -> Result<Calcit, String> {
    let components = discovered
      .as_ref()
      .as_ref()
      .map_err(|err| format!("failed to discover `:wasi-components` for Native host bridge: {err}"))?;
    let Some(component_path) = components.get(interface) else {
      return Err(format!(
        "no `:wasi-components` entry provides WIT interface '{interface}' for Native `defwasm-import` '{interface}#{symbol}'"
      ));
    };
    let component_path_str: Arc<str> = Arc::from(component_path.to_string_lossy().as_ref());
    let args_list = Arc::new(CalcitList::from(args));
    crate::injection::call_dylib_edn(
      vec![
        Calcit::Str(Arc::clone(&dylib_path_str)),
        Calcit::Str(Arc::from("call_component")),
        Calcit::Str(component_path_str),
        Calcit::Str(Arc::from(interface)),
        Calcit::Str(Arc::from(symbol)),
        Calcit::List(args_list),
      ],
      &CallStackList::default(),
    )
    .map_err(|err| err.msg)
  });

  Some(WasmImportHostBridgeGuard::install(bridge))
}

#[cfg(test)]
mod tests {
  use super::*;
  use tempfile::TempDir;

  #[test]
  fn discovers_wasi_components_map_and_list_shapes() {
    let dir = TempDir::new().expect("tempdir");
    let comp_dir = dir.path().join("components");
    fs::create_dir_all(&comp_dir).expect("mkdir components");
    let math_wasm = comp_dir.join("math.wasm");
    fs::write(&math_wasm, b"fake").expect("write math.wasm");

    // Map shape (nested map + bare string)
    fs::write(
      dir.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |demo:math/calc@0.1.0 $ {}
      :component |components/math.wasm
    |demo:math/extra@0.1.0 |components/math.wasm
"#,
    )
    .expect("write map deps.cirru");

    let map_res = discover_wasi_components_from_deps(dir.path()).expect("discover map shape");
    let expected = fs::canonicalize(&math_wasm).expect("canon math.wasm");
    assert_eq!(map_res.get("demo:math/calc@0.1.0"), Some(&expected));
    assert_eq!(map_res.get("demo:math/extra@0.1.0"), Some(&expected));

    // List shape
    fs::write(
      dir.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ []
    {} (:interface |demo:math/list-iface@0.1.0) (:component |components/math.wasm)
"#,
    )
    .expect("write list deps.cirru");

    let list_res = discover_wasi_components_from_deps(dir.path()).expect("discover list shape");
    assert_eq!(list_res.get("demo:math/list-iface@0.1.0"), Some(&expected));
  }

  #[test]
  fn rejects_component_path_traversal_and_absolute_paths() {
    let dir = TempDir::new().expect("tempdir");

    fs::write(
      dir.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |demo:evil/escape@0.1.0 $ {}
      :component |../outside.wasm
"#,
    )
    .expect("write traversal deps.cirru");

    let err = discover_wasi_components_from_deps(dir.path()).expect_err("must reject parent traversal");
    assert!(err.contains("must not escape the module root"), "unexpected error: {err}");

    fs::write(
      dir.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |demo:evil/abs@0.1.0 $ {}
      :component |/tmp/outside.wasm
"#,
    )
    .expect("write absolute deps.cirru");

    let err = discover_wasi_components_from_deps(dir.path()).expect_err("must reject absolute path");
    assert!(err.contains("must be relative to the module root"), "unexpected error: {err}");
  }

  #[test]
  fn discovers_components_across_global_local_modules_and_project_precedence() {
    let workspace = TempDir::new().expect("workspace");
    let project = workspace.path().join("proj");
    let home = workspace.path().join("home");
    fs::create_dir_all(&project).expect("mkdir proj");

    // Global module dep
    let global_mod = home.join(".config/calcit/modules/global-plugin");
    fs::create_dir_all(global_mod.join("dist")).expect("mkdir global-plugin");
    let global_wasm = global_mod.join("dist/global.wasm");
    fs::write(&global_wasm, b"g").expect("write global.wasm");
    fs::write(
      global_mod.join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |demo:shared/iface@0.1.0 |dist/global.wasm
    |demo:global/only@0.1.0 |dist/global.wasm
"#,
    )
    .expect("write global deps");

    // Local module under .calcit/modules
    let local_mod = project.join(".calcit/modules/local-plugin");
    fs::create_dir_all(local_mod.join("dist")).expect("mkdir local-plugin");
    let local_wasm = local_mod.join("dist/local.wasm");
    fs::write(&local_wasm, b"l").expect("write local.wasm");
    fs::write(
      local_mod.join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |demo:shared/iface@0.1.0 |dist/local.wasm
"#,
    )
    .expect("write local deps");

    // Project deps referencing global-plugin
    fs::write(
      project.join("deps.cirru"),
      r#"{}
  :dependencies $ {}
    |calcit-lang/global-plugin |0.1.0
"#,
    )
    .expect("write project deps");

    let discovered = discover_wasi_components_for_project(&project, Some(&home)).expect("discover merged");
    assert_eq!(
      discovered.get("demo:global/only@0.1.0"),
      Some(&fs::canonicalize(&global_wasm).expect("canon global"))
    );
    assert_eq!(
      discovered.get("demo:shared/iface@0.1.0"),
      Some(&fs::canonicalize(&local_wasm).expect("canon local"))
    );
  }

  #[test]
  fn locates_dylib_via_env_override_and_returns_none_when_absent() {
    let workspace = TempDir::new().expect("workspace");
    let project = workspace.path().join("proj");
    let home = workspace.path().join("home");
    fs::create_dir_all(&project).expect("mkdir proj");
    fs::create_dir_all(&home).expect("mkdir home");

    // Absent everywhere -> None (bridge not installed)
    assert_eq!(locate_wasi_host_dylib_with(&project, None, Some(&home)), None);
    assert!(install_wasi_component_host_bridge_with(&project, None, Some(&home)).is_none());

    // Env override pointing to missing file -> falls through to None
    let missing = workspace.path().join("does-not-exist.dylib");
    assert_eq!(locate_wasi_host_dylib_with(&project, Some(missing.as_os_str()), Some(&home)), None);

    // Env override pointing to an existing file -> wins over local/global
    let env_dylib = workspace.path().join("custom_wasmtime.dylib");
    fs::write(&env_dylib, b"fake dylib").expect("write env dylib");

    let libname = calcit_wasmtime_dylib_filename();
    let local_dylib_dir = project.join(".calcit/modules/calcit_wasmtime/dylibs");
    fs::create_dir_all(&local_dylib_dir).expect("mkdir local dylibs");
    let local_dylib = local_dylib_dir.join(libname);
    fs::write(&local_dylib, b"local dylib").expect("write local dylib");

    assert_eq!(
      locate_wasi_host_dylib_with(&project, Some(env_dylib.as_os_str()), Some(&home)),
      Some(env_dylib.clone())
    );

    // Without env override -> picks project-local dylib
    assert_eq!(locate_wasi_host_dylib_with(&project, None, Some(&home)), Some(local_dylib));
  }
}
