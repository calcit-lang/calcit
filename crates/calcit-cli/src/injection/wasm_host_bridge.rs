//! Transparent Native host bridge for `defwasm-import` via the optional
//! `calcit_wasmtime` dynamic library (zero `wasmtime` / `cranelift` dependency).
//!
//! Scans loaded module roots (`deps.cirru` in current project, `--dep` roots,
//! local `.calcit/modules/*`, and `~/.config/calcit/modules/*` for loaded
//! namespaces) for `:wasi-components` mappings (`interface -> {:component ..., :sha256 ...}`).
//! When at least one `:wasi-components` entry exists, no `WasmImportHostBridge`
//! is already registered, and `libcalcit_wasmtime.{dylib,so,dll}` is found on
//! disk, dynamically `dlopen`s it using the C-ABI buffer v1 protocol
//! (`calcit_ffi_abi_version` / `calcit_ffi_buffer_version` == 1,
//! `call_component_calcit_ffi_v1`, `calcit_ffi_free_buffer` / `calcit_ffi_buffer_free`).
//! When no host dylib is installed, leaves the bridge unset so only an actual
//! runtime call to `defwasm-import` emits `E_WASM_IMPORT_UNBOUND`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Component as PathComponent, Path, PathBuf};
use std::sync::{Arc, Mutex};

use calcit_core::calcit::Calcit;
use calcit_core::data::edn::{calcit_to_edn, edn_to_calcit};
use calcit_core::snapshot::Snapshot;
use calcit_core::wasm::ffi_abi::{
  BUFFER_FREE_SYMBOL, BUFFER_PROTOCOL_VERSION, BUFFER_PROTOCOL_VERSION_SYMBOL, FfiBuffer, FfiBufferCall, FfiBufferFree,
  FfiBufferVersion, copy_and_free_buffer, decode_buffer_response, encode_buffer_request,
};
use calcit_core::{WasmImportHostBridgeGuard, has_wasm_import_host_bridge};
use cirru_edn::{Edn, EdnListView};

/// Primary environment variable pointing to an explicit `calcit_wasmtime` dynamic library.
pub const CALCIT_WASM_HOST_DYLIB_ENV: &str = "CALCIT_WASM_HOST_DYLIB";
/// Backward-compatible alias environment variable for `calcit_wasmtime`.
pub const CALCIT_WASI_HOST_DYLIB_ENV: &str = "CALCIT_WASI_HOST_DYLIB";

const ABI_VERSION_ALT_SYMBOL: &[u8] = b"calcit_ffi_abi_version";
const CALL_COMPONENT_V1_SYMBOL: &[u8] = b"call_component_calcit_ffi_v1";
const FREE_BUFFER_ALT_SYMBOL: &[u8] = b"calcit_ffi_free_buffer";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WasiComponentSpec {
  pub(crate) component_path: PathBuf,
  pub(crate) sha256: Option<String>,
}

fn calcit_wasmtime_dylib_filenames() -> &'static [&'static str] {
  #[cfg(target_os = "macos")]
  {
    &["libcalcit_wasmtime.dylib"]
  }
  #[cfg(target_os = "windows")]
  {
    &["libcalcit_wasmtime.dll", "calcit_wasmtime.dll"]
  }
  #[cfg(not(any(target_os = "macos", target_os = "windows")))]
  {
    &["libcalcit_wasmtime.so"]
  }
}

fn user_home_dir() -> Option<PathBuf> {
  std::env::var_os("HOME")
    .or_else(|| std::env::var_os("USERPROFILE"))
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
}

fn normalize_module_root(path: &Path) -> &Path {
  if path.as_os_str().is_empty() {
    return Path::new(".");
  }
  if path.is_file() || path.extension().and_then(OsStr::to_str) == Some("cirru") {
    match path.parent() {
      Some(parent) if !parent.as_os_str().is_empty() => parent,
      _ => Path::new("."),
    }
  } else {
    path
  }
}

fn project_dir_from_snapshot(snapshot_path: &str) -> PathBuf {
  normalize_module_root(Path::new(snapshot_path)).to_path_buf()
}

// ---------------------------------------------------------------------------
// Standalone FIPS 180-4 SHA-256 (zero external crate dependency)
// ---------------------------------------------------------------------------

const SHA256_IV: [u32; 8] = [
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

const SHA256_K: [u32; 64] = [
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
  0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
  0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
  0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
  0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
  0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
  let mut w = [0u32; 64];
  for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
    w[i] = u32::from_be_bytes(*chunk);
  }
  for i in 16..64 {
    let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
    let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
    w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
  }
  let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
  for i in 0..64 {
    let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
    let ch = (e & f) ^ ((!e) & g);
    let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
    let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
    let maj = (a & b) ^ (a & c) ^ (b & c);
    let temp2 = s0.wrapping_add(maj);
    h = g;
    g = f;
    f = e;
    e = d.wrapping_add(temp1);
    d = c;
    c = b;
    b = a;
    a = temp1.wrapping_add(temp2);
  }
  state[0] = state[0].wrapping_add(a);
  state[1] = state[1].wrapping_add(b);
  state[2] = state[2].wrapping_add(c);
  state[3] = state[3].wrapping_add(d);
  state[4] = state[4].wrapping_add(e);
  state[5] = state[5].wrapping_add(f);
  state[6] = state[6].wrapping_add(g);
  state[7] = state[7].wrapping_add(h);
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
  let mut state = SHA256_IV;
  let (blocks, rem) = data.as_chunks::<64>();
  for block in blocks {
    sha256_compress(&mut state, block);
  }
  let mut tail = [0u8; 128];
  tail[..rem.len()].copy_from_slice(rem);
  tail[rem.len()] = 0x80;
  let total_bits = (data.len() as u64).wrapping_mul(8);
  let pad_blocks = if rem.len() + 9 <= 64 { 1 } else { 2 };
  let len_offset = pad_blocks * 64 - 8;
  tail[len_offset..len_offset + 8].copy_from_slice(&total_bits.to_be_bytes());
  for block in tail[..pad_blocks * 64].as_chunks::<64>().0 {
    sha256_compress(&mut state, block);
  }
  let mut digest = [0u8; 32];
  for (i, word) in state.iter().enumerate() {
    digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
  }
  hex::encode(digest)
}

fn normalize_sha256_expectation(raw: &str, iface: &str, deps_path: &Path) -> Result<String, String> {
  let lower = raw.trim().to_ascii_lowercase();
  let stripped = lower
    .strip_prefix("sha256:")
    .or_else(|| lower.strip_prefix("sha256="))
    .unwrap_or(lower.as_str());
  if stripped.len() != 64 || !stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
    return Err(format!(
      "invalid `:sha256` digest `{raw}` for `{iface}` in {}; expected 64 hex characters",
      deps_path.display()
    ));
  }
  Ok(stripped.to_owned())
}

// ---------------------------------------------------------------------------
// `:wasi-components` Discovery
// ---------------------------------------------------------------------------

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

/// Parse `:wasi-components` entries (including optional `:sha256`) from `<module_root>/deps.cirru`.
pub(crate) fn discover_wasi_component_specs_from_deps(module_root: &Path) -> Result<BTreeMap<String, WasiComponentSpec>, String> {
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
  if !content.contains("wasi-components") {
    return Ok(BTreeMap::new());
  }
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
        let (rel_path, sha256) = match val {
          Edn::Str(path) => (path.to_string(), None),
          Edn::Map(_) => {
            let entry_view = val.view_map().map_err(|e| {
              format!(
                "invalid `:wasi-components` entry for `{iface_trimmed}` in {}: {e}",
                deps_path.display()
              )
            })?;
            let rel = match entry_view.get_or_nil("component") {
              Edn::Str(path) => path.to_string(),
              other => {
                return Err(format!(
                  "`:wasi-components` entry `{iface_trimmed}` in {} must specify string `:component`, got {other}",
                  deps_path.display()
                ));
              }
            };
            let sha = match entry_view.get_or_nil("sha256") {
              Edn::Nil => None,
              Edn::Str(digest) => Some(normalize_sha256_expectation(&digest, iface_trimmed, &deps_path)?),
              other => {
                return Err(format!(
                  "`:wasi-components` entry `{iface_trimmed}` in {} `:sha256` must be a string, got {other}",
                  deps_path.display()
                ));
              }
            };
            (rel, sha)
          }
          other => {
            return Err(format!(
              "invalid `:wasi-components` value for `{iface_trimmed}` in {}; expected map with `:component` or string path, got {other}",
              deps_path.display()
            ));
          }
        };
        let resolved = resolve_safe_relative_component_path(effective_root, &rel_path, &deps_path)?;
        out.insert(
          iface_trimmed.to_owned(),
          WasiComponentSpec {
            component_path: resolved,
            sha256,
          },
        );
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
        let sha256 = match entry_view.get_or_nil("sha256") {
          Edn::Nil => None,
          Edn::Str(digest) => Some(normalize_sha256_expectation(&digest, iface_trimmed, &deps_path)?),
          other => {
            return Err(format!(
              "`:wasi-components` list entry `{iface_trimmed}` in {} `:sha256` must be a string, got {other}",
              deps_path.display()
            ));
          }
        };
        let resolved = resolve_safe_relative_component_path(effective_root, &rel_path, &deps_path)?;
        out.insert(
          iface_trimmed.to_owned(),
          WasiComponentSpec {
            component_path: resolved,
            sha256,
          },
        );
      }
      Ok(out)
    }
    other => Err(format!(
      "invalid `:wasi-components` in {}; expected a map or list, got {other}",
      deps_path.display()
    )),
  }
}

#[cfg(test)]
pub(crate) fn discover_wasi_components_from_deps(module_root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
  Ok(
    discover_wasi_component_specs_from_deps(module_root)?
      .into_iter()
      .map(|(k, v)| (k, v.component_path))
      .collect(),
  )
}

/// Extract safe module directory names referenced in `<root>/deps.cirru` `:dependencies`.
fn dependency_module_names_from_deps(root: &Path) -> Vec<String> {
  let deps_path = root.join("deps.cirru");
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

/// Check whether `<mod_dir>/calcit.cirru` owns any namespace currently loaded in `loaded_namespaces`.
fn global_module_matches_loaded_namespaces(mod_dir: &Path, loaded_namespaces: &HashSet<String>) -> bool {
  if loaded_namespaces.is_empty() {
    return false;
  }
  let snap_path = mod_dir.join("calcit.cirru");
  let Ok(content) = fs::read_to_string(&snap_path) else {
    return false;
  };
  let Ok(data) = cirru_edn::parse(&content) else {
    return false;
  };
  let Ok(view) = data.view_map() else {
    return false;
  };
  if let Edn::Str(pkg) = view.get_or_nil("package") {
    let pkg_prefix = format!("{pkg}.");
    if loaded_namespaces.iter().any(|ns| ns == pkg.as_ref() || ns.starts_with(&pkg_prefix)) {
      return true;
    }
  }
  if let Edn::Map(files) = view.get_or_nil("files") {
    for key in files.0.keys() {
      let ns_name = match key {
        Edn::Str(s) => s.as_ref(),
        Edn::Symbol(s) => s.as_ref(),
        Edn::Tag(t) => t.ref_str(),
        _ => continue,
      };
      if loaded_namespaces.contains(ns_name) {
        return true;
      }
    }
  }
  false
}

fn scan_local_modules_dir(root: &Path, merged: &mut BTreeMap<String, WasiComponentSpec>) -> Result<(), String> {
  let local_modules = root.join(".calcit/modules");
  if local_modules.is_dir()
    && let Ok(read_dir) = fs::read_dir(&local_modules)
  {
    let mut mod_dirs: Vec<PathBuf> = read_dir
      .filter_map(|entry| entry.ok().map(|e| e.path()))
      .filter(|path| path.is_dir())
      .collect();
    mod_dirs.sort();
    for mod_dir in mod_dirs {
      for (iface, spec) in discover_wasi_component_specs_from_deps(&mod_dir)? {
        merged.insert(iface, spec);
      }
    }
  }
  Ok(())
}

/// Discover `:wasi-components` across global `~/.config/calcit/modules/*` (for
/// project `:dependencies`, snapshot `:modules`, and any module whose namespaces
/// are loaded in `snapshot`), explicit `--dep` roots, local `.calcit/modules/*`,
/// and the project root `deps.cirru`.
pub(crate) fn discover_wasi_component_specs_for_program(
  project_dir: &Path,
  extra_dep_roots: &[PathBuf],
  snapshot: Option<&Snapshot>,
  home_dir: Option<&Path>,
) -> Result<BTreeMap<String, WasiComponentSpec>, String> {
  let effective_dir = if project_dir.as_os_str().is_empty() {
    Path::new(".")
  } else {
    project_dir
  };
  let mut merged = BTreeMap::new();

  let loaded_namespaces: HashSet<String> = snapshot
    .map(|snap| snap.files.keys().filter(|ns| ns.as_str() != "calcit.core").cloned().collect())
    .unwrap_or_default();

  // 1. Global `~/.config/calcit/modules/<mod>/deps.cirru` for declared dependencies or loaded namespaces.
  if let Some(home) = home_dir {
    let global_modules = home.join(".config/calcit/modules");
    if global_modules.is_dir() {
      let mut explicit_global_names: HashSet<String> = dependency_module_names_from_deps(effective_dir).into_iter().collect();
      for dep_root in extra_dep_roots {
        explicit_global_names.extend(dependency_module_names_from_deps(normalize_module_root(dep_root)));
      }
      if let Some(snap) = snapshot {
        for entry in snap.entries.values() {
          for raw_mod in &entry.modules {
            let trimmed = raw_mod.trim_end_matches('/');
            let folder = trimmed.rsplit('/').next().unwrap_or(trimmed).trim();
            if !folder.is_empty() && folder != "." && folder != ".." {
              explicit_global_names.insert(folder.to_owned());
            }
          }
        }
      }

      if let Ok(read_dir) = fs::read_dir(&global_modules) {
        let mut mod_dirs: Vec<PathBuf> = read_dir
          .filter_map(|entry| entry.ok().map(|e| e.path()))
          .filter(|path| path.is_dir())
          .collect();
        mod_dirs.sort();
        for mod_dir in mod_dirs {
          let folder_name = mod_dir.file_name().and_then(OsStr::to_str).unwrap_or("");
          let is_explicit = explicit_global_names.contains(folder_name);
          if !is_explicit {
            let deps_file = mod_dir.join("deps.cirru");
            let Ok(deps_text) = fs::read_to_string(&deps_file) else {
              continue;
            };
            if !deps_text.contains("wasi-components") || !global_module_matches_loaded_namespaces(&mod_dir, &loaded_namespaces) {
              continue;
            }
          }
          for (iface, spec) in discover_wasi_component_specs_from_deps(&mod_dir)? {
            merged.insert(iface, spec);
          }
        }
      }
    }
  }

  // 2. Explicit `--dep` roots (their `.calcit/modules/*` and their own `deps.cirru`).
  for dep_root in extra_dep_roots {
    let eff_dep = normalize_module_root(dep_root);
    scan_local_modules_dir(eff_dep, &mut merged)?;
    for (iface, spec) in discover_wasi_component_specs_from_deps(eff_dep)? {
      merged.insert(iface, spec);
    }
  }

  // 3. Project-local `<project_dir>/.calcit/modules/*/deps.cirru`.
  scan_local_modules_dir(effective_dir, &mut merged)?;

  // 4. Project root `<project_dir>/deps.cirru` (highest precedence).
  for (iface, spec) in discover_wasi_component_specs_from_deps(effective_dir)? {
    merged.insert(iface, spec);
  }

  Ok(merged)
}

// ---------------------------------------------------------------------------
// Dynamic Library Location & C-ABI Buffer v1 Loader
// ---------------------------------------------------------------------------

/// Locate the optional `calcit_wasmtime` host dylib across env overrides,
/// project/`--dep` roots, `~/.config/calcit/modules/calcit_wasmtime/dylibs`,
/// and `~/.local/lib`.
pub(crate) fn locate_wasi_host_dylib_with(
  project_dir: &Path,
  extra_dep_roots: &[PathBuf],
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
  let libnames = calcit_wasmtime_dylib_filenames();

  let mut roots: Vec<&Path> = Vec::with_capacity(1 + extra_dep_roots.len());
  roots.push(effective_dir);
  for dep_root in extra_dep_roots {
    roots.push(normalize_module_root(dep_root));
  }

  // `<project_or_dep_roots>/dylibs/libcalcit_wasmtime.*` and `<root>/.calcit/modules/calcit_wasmtime/dylibs/libcalcit_wasmtime.*`
  for root in &roots {
    for &libname in libnames {
      let direct = root.join("dylibs").join(libname);
      if direct.is_file() {
        return Some(direct);
      }
      let local_mod = root.join(".calcit/modules/calcit_wasmtime/dylibs").join(libname);
      if local_mod.is_file() {
        return Some(local_mod);
      }
    }
  }

  if let Some(home) = home_dir {
    for &libname in libnames {
      let global_mod = home.join(".config/calcit/modules/calcit_wasmtime/dylibs").join(libname);
      if global_mod.is_file() {
        return Some(global_mod);
      }
    }
    for &libname in libnames {
      let local_lib = home.join(".local/lib").join(libname);
      if local_lib.is_file() {
        return Some(local_lib);
      }
    }
  }

  None
}

pub(crate) struct LoadedWasmHostPlugin {
  _library: Arc<libloading::Library>,
  lib_label: String,
  call_fn: FfiBufferCall,
  free_fn: FfiBufferFree,
}

impl LoadedWasmHostPlugin {
  /// Dynamically `dlopen` `dylib_path`, verify ABI version == 1
  /// (`calcit_ffi_abi_version` or `calcit_ffi_buffer_version`), and resolve
  /// `call_component_calcit_ffi_v1` + (`calcit_ffi_free_buffer` or `calcit_ffi_buffer_free`).
  pub(crate) fn open(dylib_path: &Path) -> Result<Self, String> {
    let lib_label = dylib_path.to_string_lossy().into_owned();
    let lib = unsafe { libloading::Library::new(dylib_path) }
      .map_err(|err| format!("failed to dlopen WASI host plugin `{lib_label}`: {err}"))?;

    let abi_version = unsafe {
      lib
        .get::<FfiBufferVersion>(ABI_VERSION_ALT_SYMBOL)
        .or_else(|_| lib.get::<FfiBufferVersion>(BUFFER_PROTOCOL_VERSION_SYMBOL))
        .map(|sym| sym())
        .map_err(|err| {
          format!("WASI host plugin `{lib_label}` is missing `calcit_ffi_abi_version` / `calcit_ffi_buffer_version`: {err}")
        })?
    };
    if abi_version != BUFFER_PROTOCOL_VERSION {
      return Err(format!(
        "WASI host plugin `{lib_label}` ABI version mismatch: plugin={abi_version}, expected={BUFFER_PROTOCOL_VERSION}"
      ));
    }

    let call_fn = unsafe {
      *lib
        .get::<FfiBufferCall>(CALL_COMPONENT_V1_SYMBOL)
        .map_err(|err| format!("WASI host plugin `{lib_label}` is missing `call_component_calcit_ffi_v1`: {err}"))?
    };

    let free_fn = unsafe {
      *lib
        .get::<FfiBufferFree>(FREE_BUFFER_ALT_SYMBOL)
        .or_else(|_| lib.get::<FfiBufferFree>(BUFFER_FREE_SYMBOL))
        .map_err(|err| {
          format!("WASI host plugin `{lib_label}` is missing `calcit_ffi_free_buffer` / `calcit_ffi_buffer_free`: {err}")
        })?
    };

    Ok(Self {
      _library: Arc::new(lib),
      lib_label,
      call_fn,
      free_fn,
    })
  }

  pub(crate) fn call_component(
    &self,
    component_wasm_path: &Path,
    interface: &str,
    symbol: &str,
    args: &[Calcit],
  ) -> Result<Calcit, String> {
    let mut marshaled_args = Vec::with_capacity(args.len());
    for arg in args {
      marshaled_args.push(calcit_to_edn(arg)?);
    }
    let comp_path_str = component_wasm_path.to_string_lossy();
    let req_args = vec![
      Edn::str(comp_path_str.as_ref()),
      Edn::str(interface),
      Edn::str(symbol),
      Edn::List(EdnListView(marshaled_args)),
    ];
    let request = encode_buffer_request(req_args)?;
    let mut output = FfiBuffer::empty();
    let status = unsafe { (self.call_fn)(request.as_ptr(), request.len(), &mut output) };
    let output_bytes = unsafe { copy_and_free_buffer(output, self.free_fn, &self.lib_label, "call_component_calcit_ffi_v1") }?;
    let ret_edn = decode_buffer_response(status, output_bytes, &self.lib_label, "call_component_calcit_ffi_v1")?;
    Ok(edn_to_calcit(&ret_edn, &Calcit::Nil))
  }
}

fn verify_component_sha256_once(
  cache: &Mutex<HashMap<PathBuf, Result<(), String>>>,
  spec: &WasiComponentSpec,
  interface: &str,
) -> Result<(), String> {
  let Some(expected_hex) = spec.sha256.as_deref() else {
    return Ok(());
  };
  let mut guard = cache.lock().expect("lock sha256 verification cache");
  if let Some(cached) = guard.get(&spec.component_path) {
    return cached.clone();
  }
  let check = match fs::read(&spec.component_path) {
    Ok(bytes) => {
      let actual_hex = sha256_hex(&bytes);
      if actual_hex == expected_hex {
        Ok(())
      } else {
        Err(format!(
          "SHA-256 mismatch for `:wasi-components` provider `{}` (`{interface}`): expected {expected_hex}, got {actual_hex}",
          spec.component_path.display()
        ))
      }
    }
    Err(err) => Err(format!(
      "failed to read `:wasi-components` provider `{}` (`{interface}`) for SHA-256 verification: {err}",
      spec.component_path.display()
    )),
  };
  guard.insert(spec.component_path.clone(), check.clone());
  check
}

fn resolve_env_dylib_override() -> Option<std::ffi::OsString> {
  std::env::var_os(CALCIT_WASM_HOST_DYLIB_ENV)
    .filter(|v| !v.is_empty())
    .or_else(|| std::env::var_os(CALCIT_WASI_HOST_DYLIB_ENV).filter(|v| !v.is_empty()))
}

/// Install a Native `defwasm-import` host bridge backed by `calcit_wasmtime` for
/// the loaded program (`snapshot_path`, explicit `--dep` directories, and loaded
/// `Snapshot` namespaces), when at least one `:wasi-components` entry exists, no
/// bridge is already installed, and `libcalcit_wasmtime` is available.
pub fn install_wasi_component_host_bridge_for_program(
  snapshot_path: &str,
  extra_dep_roots: &[PathBuf],
  snapshot: Option<&Snapshot>,
) -> Option<WasmImportHostBridgeGuard> {
  let project_dir = project_dir_from_snapshot(snapshot_path);
  let env_override = resolve_env_dylib_override();
  let home_dir = user_home_dir();
  install_wasi_component_host_bridge_with(
    &project_dir,
    extra_dep_roots,
    snapshot,
    env_override.as_deref(),
    home_dir.as_deref(),
  )
}

/// Convenience wrapper for snapshot-only callers without extra `--dep` roots.
pub fn install_wasi_component_host_bridge_for_snapshot(snapshot_path: &str) -> Option<WasmImportHostBridgeGuard> {
  install_wasi_component_host_bridge_for_program(snapshot_path, &[], None)
}

pub(crate) fn install_wasi_component_host_bridge_with(
  project_dir: &Path,
  extra_dep_roots: &[PathBuf],
  snapshot: Option<&Snapshot>,
  env_override: Option<&OsStr>,
  home_dir: Option<&Path>,
) -> Option<WasmImportHostBridgeGuard> {
  if has_wasm_import_host_bridge() {
    return None;
  }
  let discovered = discover_wasi_component_specs_for_program(project_dir, extra_dep_roots, snapshot, home_dir);
  if matches!(&discovered, Ok(map) if map.is_empty()) {
    return None;
  }
  let dylib_path = locate_wasi_host_dylib_with(project_dir, extra_dep_roots, env_override, home_dir)?;
  let plugin_result = Arc::new(LoadedWasmHostPlugin::open(&dylib_path));
  let discovered = Arc::new(discovered);
  let sha256_cache: Arc<Mutex<HashMap<PathBuf, Result<(), String>>>> = Arc::new(Mutex::new(HashMap::new()));

  let bridge = Arc::new(move |interface: &str, symbol: &str, args: &[Calcit]| -> Result<Calcit, String> {
    let components = discovered
      .as_ref()
      .as_ref()
      .map_err(|err| format!("failed to discover `:wasi-components` for Native host bridge: {err}"))?;
    let Some(spec) = components.get(interface) else {
      return Err(format!(
        "no `:wasi-components` entry provides WIT interface '{interface}' for Native `defwasm-import` '{interface}#{symbol}'"
      ));
    };
    verify_component_sha256_once(&sha256_cache, spec, interface)?;
    let plugin = plugin_result.as_ref().as_ref().map_err(Clone::clone)?;
    plugin.call_component(&spec.component_path, interface, symbol, args)
  });

  Some(WasmImportHostBridgeGuard::install(bridge))
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::process::Command;
  use tempfile::TempDir;

  #[test]
  fn sha256_matches_fips_180_4_test_vectors() {
    assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(
      sha256_hex(b"abc"),
      "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
      sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
      "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
  }

  #[test]
  fn discovers_wasi_components_map_and_list_shapes_with_optional_sha256() {
    let dir = TempDir::new().expect("tempdir");
    let comp_dir = dir.path().join("components");
    fs::create_dir_all(&comp_dir).expect("mkdir components");
    let math_wasm = comp_dir.join("math.wasm");
    fs::write(&math_wasm, b"abc").expect("write math.wasm");
    let expected_sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    // Map shape (nested map with `:sha256` + bare string)
    fs::write(
      dir.path().join("deps.cirru"),
      format!(
        r#"{{}}
  :wasi-components $ {{}}
    |demo:math/calc@0.1.0 $ {{}}
      :component |components/math.wasm
      :sha256 |SHA256:{expected_sha}
    |demo:math/extra@0.1.0 |components/math.wasm
"#
      ),
    )
    .expect("write map deps.cirru");

    let specs = discover_wasi_component_specs_from_deps(dir.path()).expect("discover map shape");
    let expected_path = fs::canonicalize(&math_wasm).expect("canon math.wasm");
    assert_eq!(
      specs.get("demo:math/calc@0.1.0"),
      Some(&WasiComponentSpec {
        component_path: expected_path.clone(),
        sha256: Some(expected_sha.to_owned()),
      })
    );
    assert_eq!(
      specs.get("demo:math/extra@0.1.0"),
      Some(&WasiComponentSpec {
        component_path: expected_path.clone(),
        sha256: None,
      })
    );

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
    assert_eq!(list_res.get("demo:math/list-iface@0.1.0"), Some(&expected_path));

    // Invalid sha256 rejected
    fs::write(
      dir.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |demo:math/bad@0.1.0 $ {}
      :component |components/math.wasm
      :sha256 |not-64-hex
"#,
    )
    .expect("write bad sha256 deps.cirru");
    let bad_err = discover_wasi_component_specs_from_deps(dir.path()).expect_err("must reject invalid sha256");
    assert!(bad_err.contains("expected 64 hex characters"), "unexpected: {bad_err}");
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
  fn discovers_components_across_global_loaded_ns_dep_roots_local_modules_and_project() {
    let workspace = TempDir::new().expect("workspace");
    let project = workspace.path().join("proj");
    let dep_root = workspace.path().join("extra-dep");
    let home = workspace.path().join("home");
    fs::create_dir_all(&project).expect("mkdir proj");
    fs::create_dir_all(&dep_root).expect("mkdir extra-dep");

    // 1. Global module matched via `:dependencies`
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

    // 2. Global module matched via loaded namespace in `Snapshot` (without being in project `deps.cirru`)
    let ns_global_mod = home.join(".config/calcit/modules/ns-matched-plugin");
    fs::create_dir_all(ns_global_mod.join("dist")).expect("mkdir ns-matched-plugin");
    let ns_global_wasm = ns_global_mod.join("dist/ns.wasm");
    fs::write(&ns_global_wasm, b"ns").expect("write ns.wasm");
    fs::write(
      ns_global_mod.join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |demo:ns/loaded@0.1.0 |dist/ns.wasm
"#,
    )
    .expect("write ns global deps");
    fs::write(
      ns_global_mod.join("calcit.cirru"),
      r#"{} (:package |ns-matched)
  :files $ {}
    |ns-matched.core $ {}
"#,
    )
    .expect("write ns global calcit.cirru");

    // 3. Explicit `--dep` root
    let dep_wasm = dep_root.join("dep.wasm");
    fs::write(&dep_wasm, b"d").expect("write dep.wasm");
    fs::write(
      dep_root.join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |demo:dep/only@0.1.0 |dep.wasm
"#,
    )
    .expect("write dep_root deps");

    // 4. Local module under `.calcit/modules`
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

    let mut snap = Snapshot::default();
    snap.files.insert(
      "ns-matched.core".to_owned(),
      calcit_core::snapshot::create_file_from_snippet("defn f () &unit").expect("file entry"),
    );

    let discovered = discover_wasi_component_specs_for_program(&project, std::slice::from_ref(&dep_root), Some(&snap), Some(&home))
      .expect("discover merged");
    assert_eq!(
      discovered.get("demo:global/only@0.1.0").map(|s| &s.component_path),
      Some(&fs::canonicalize(&global_wasm).expect("canon global"))
    );
    assert_eq!(
      discovered.get("demo:ns/loaded@0.1.0").map(|s| &s.component_path),
      Some(&fs::canonicalize(&ns_global_wasm).expect("canon ns global"))
    );
    assert_eq!(
      discovered.get("demo:dep/only@0.1.0").map(|s| &s.component_path),
      Some(&fs::canonicalize(&dep_wasm).expect("canon dep"))
    );
    assert_eq!(
      discovered.get("demo:shared/iface@0.1.0").map(|s| &s.component_path),
      Some(&fs::canonicalize(&local_wasm).expect("canon local"))
    );
  }

  #[test]
  fn locates_dylib_across_all_search_tiers_and_returns_none_when_absent() {
    let workspace = TempDir::new().expect("workspace");
    let project = workspace.path().join("proj");
    let dep_root = workspace.path().join("dep");
    let home = workspace.path().join("home");
    fs::create_dir_all(&project).expect("mkdir proj");
    fs::create_dir_all(&dep_root).expect("mkdir dep");
    fs::create_dir_all(&home).expect("mkdir home");

    // Absent everywhere -> None
    assert_eq!(locate_wasi_host_dylib_with(&project, &[], None, Some(&home)), None);

    let libname = calcit_wasmtime_dylib_filenames()[0];

    // Tier 4: `~/.local/lib/<libname>`
    let home_local_lib = home.join(".local/lib");
    fs::create_dir_all(&home_local_lib).expect("mkdir ~/.local/lib");
    let tier4 = home_local_lib.join(libname);
    fs::write(&tier4, b"t4").expect("write tier4");
    assert_eq!(locate_wasi_host_dylib_with(&project, &[], None, Some(&home)), Some(tier4));

    // Tier 3: `~/.config/calcit/modules/calcit_wasmtime/dylibs/<libname>` overrides `~/.local/lib`
    let home_mod_dylibs = home.join(".config/calcit/modules/calcit_wasmtime/dylibs");
    fs::create_dir_all(&home_mod_dylibs).expect("mkdir home mod dylibs");
    let tier3 = home_mod_dylibs.join(libname);
    fs::write(&tier3, b"t3").expect("write tier3");
    assert_eq!(locate_wasi_host_dylib_with(&project, &[], None, Some(&home)), Some(tier3));

    // Tier 2b: `<dep_root>/dylibs/<libname>` overrides global
    let dep_dylibs = dep_root.join("dylibs");
    fs::create_dir_all(&dep_dylibs).expect("mkdir dep dylibs");
    let tier2b = dep_dylibs.join(libname);
    fs::write(&tier2b, b"t2b").expect("write tier2b");
    assert_eq!(
      locate_wasi_host_dylib_with(&project, std::slice::from_ref(&dep_root), None, Some(&home)),
      Some(tier2b)
    );

    // Tier 2a: `<project>/dylibs/<libname>` overrides dep_root
    let proj_dylibs = project.join("dylibs");
    fs::create_dir_all(&proj_dylibs).expect("mkdir proj dylibs");
    let tier2a = proj_dylibs.join(libname);
    fs::write(&tier2a, b"t2a").expect("write tier2a");
    assert_eq!(
      locate_wasi_host_dylib_with(&project, std::slice::from_ref(&dep_root), None, Some(&home)),
      Some(tier2a)
    );

    // Tier 1: `CALCIT_WASM_HOST_DYLIB` env override wins over all
    let env_dylib = workspace.path().join("custom_wasmtime.dylib");
    fs::write(&env_dylib, b"env").expect("write env dylib");
    assert_eq!(
      locate_wasi_host_dylib_with(&project, &[], Some(env_dylib.as_os_str()), Some(&home)),
      Some(env_dylib)
    );
  }

  fn compile_mock_c_abi_v1_host_dylib(dir: &Path) -> PathBuf {
    let src = dir.join("mock_wasmtime_host.rs");
    let out = dir.join(calcit_wasmtime_dylib_filenames()[0]);
    fs::write(
      &src,
      r#"
#[repr(C)]
pub struct CalcitFfiBuffer {
  pub ptr: *mut u8,
  pub len: usize,
  pub cap: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn calcit_ffi_abi_version() -> u32 {
  1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn calcit_ffi_free_buffer(buf: CalcitFfiBuffer) {
  if !buf.ptr.is_null() && buf.cap > 0 {
    drop(unsafe { Vec::from_raw_parts(buf.ptr, buf.len, buf.cap) });
  }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn call_component_calcit_ffi_v1(
  req_ptr: *const u8,
  req_len: usize,
  out: *mut CalcitFfiBuffer,
) -> i32 {
  let req = unsafe { std::slice::from_raw_parts(req_ptr, req_len) };
  let req_str = std::str::from_utf8(req).unwrap_or("");
  // Verify the marshaled request contains component path, interface, symbol, and args `(19 23)`.
  let resp = if req_str.contains("demo:math/calc@0.1.0") && req_str.contains("add") && req_str.contains("19") && req_str.contains("23") {
    "do 42".to_owned()
  } else {
    format!("do |unexpected-req:{}", req_str.replace('\n', " "))
  };
  let mut bytes = resp.into_bytes().into_boxed_slice().into_vec();
  let buf = CalcitFfiBuffer {
    ptr: bytes.as_mut_ptr(),
    len: bytes.len(),
    cap: bytes.capacity(),
  };
  std::mem::forget(bytes);
  unsafe { *out = buf };
  0
}
"#,
    )
    .expect("write mock host source");

    let status = Command::new("rustc")
      .args(["--edition=2024", "--crate-type", "cdylib"])
      .arg(&src)
      .arg("-o")
      .arg(&out)
      .status()
      .expect("invoke rustc for mock cdylib");
    assert!(status.success(), "rustc failed to compile mock C-ABI v1 host cdylib");
    out
  }

  #[test]
  fn dynamically_dlopens_c_abi_v1_plugin_verifies_sha256_and_invokes_bridge() {
    let _lock = crate::GLOBAL_TEST_LOCK.lock().expect("global test lock");
    let _cleared = WasmImportHostBridgeGuard::cleared();

    let workspace = TempDir::new().expect("workspace");
    let project = workspace.path().join("proj");
    let home = workspace.path().join("home");
    fs::create_dir_all(project.join("components")).expect("mkdir components");
    fs::create_dir_all(project.join("dylibs")).expect("mkdir dylibs");
    fs::create_dir_all(&home).expect("mkdir home");

    // Compile a real C-ABI v1 dynamic plugin into `<project>/dylibs/libcalcit_wasmtime.*`!
    let _dylib = compile_mock_c_abi_v1_host_dylib(&project.join("dylibs"));

    // 1. Empty `:wasi-components` -> bridge is NOT installed even when dylib exists.
    assert!(install_wasi_component_host_bridge_with(&project, &[], None, None, Some(&home)).is_none());
    assert!(!has_wasm_import_host_bridge());

    // 2. Write a provider component with valid `:sha256`.
    let wasm_file = project.join("components/math.wasm");
    fs::write(&wasm_file, b"abc").expect("write math.wasm");
    let valid_sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    fs::write(
      project.join("deps.cirru"),
      format!(
        r#"{{}}
  :wasi-components $ {{}}
    |demo:math/calc@0.1.0 $ {{}}
      :component |components/math.wasm
      :sha256 |{valid_sha}
"#
      ),
    )
    .expect("write deps.cirru");

    {
      let guard = install_wasi_component_host_bridge_with(&project, &[], None, None, Some(&home)).expect("install bridge");
      assert!(has_wasm_import_host_bridge());

      // Existing bridge prevents duplicate auto-install.
      assert!(install_wasi_component_host_bridge_with(&project, &[], None, None, Some(&home)).is_none());

      let plugin = LoadedWasmHostPlugin::open(&project.join("dylibs").join(calcit_wasmtime_dylib_filenames()[0])).expect("open plugin");
      let ret = plugin
        .call_component(
          &wasm_file,
          "demo:math/calc@0.1.0",
          "add",
          &[Calcit::Number(19.0), Calcit::Number(23.0)],
        )
        .expect("call_component via C-ABI v1");
      assert_eq!(ret, Calcit::Number(42.0));
      drop(guard);
    }
    assert!(!has_wasm_import_host_bridge());

    // 3. Tamper with `math.wasm` so SHA-256 verification fails deterministically!
    fs::write(&wasm_file, b"tampered-bytes").expect("tamper math.wasm");
    let specs = discover_wasi_component_specs_for_program(&project, &[], None, Some(&home)).expect("discover specs");
    let spec = specs.get("demo:math/calc@0.1.0").expect("math spec");
    let cache = Mutex::new(HashMap::new());
    let sha_err = verify_component_sha256_once(&cache, spec, "demo:math/calc@0.1.0").expect_err("must detect SHA-256 mismatch");
    assert!(sha_err.contains("SHA-256 mismatch"), "unexpected error: {sha_err}");
  }
}
