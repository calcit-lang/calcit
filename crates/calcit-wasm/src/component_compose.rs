//! General WASI Component composition pass for custom `defwasm-import` interfaces.
//!
//! Wires provider WASI Components (from explicit `--compose <iface>=<path.wasm>` flags
//! or auto-discovered `:wasi-components` entries in loaded `deps.cirru` manifests) into
//! a compiled Calcit guest Component via `wasm_compose::graph::CompositionGraph`, leaving
//! any unmatched imports (such as `wasi:*` or host-provided interfaces) as outer imports.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component as PathComponent, Path, PathBuf};

use cirru_edn::Edn;
use wasm_compose::graph::{Component, CompositionGraph, EncodeOptions, InstanceId};

use crate::wit_world::parse_wit_interface_path;

/// Parse a CLI `--compose <wit-interface>=<path.wasm>` argument.
pub fn parse_compose_cli_arg(raw: &str) -> Result<(String, PathBuf), String> {
  let Some((iface_raw, path_raw)) = raw.split_once('=') else {
    return Err(format!(
      "E_WASI_COMPOSE: invalid `--compose` value `{raw}`; expected `<wit-interface>=<path.wasm>`"
    ));
  };
  let iface = iface_raw.trim();
  let path_str = path_raw.trim();
  if iface.is_empty() || path_str.is_empty() {
    return Err(format!(
      "E_WASI_COMPOSE: invalid `--compose` value `{raw}`; both `<wit-interface>` and `<path.wasm>` must be non-empty"
    ));
  }
  parse_wit_interface_path(iface).map_err(|err| format!("E_WASI_COMPOSE: invalid `--compose` interface `{iface}`: {err}"))?;
  Ok((iface.to_owned(), PathBuf::from(path_str)))
}

/// Safely resolve a relative `:component` path under `module_root`, rejecting
/// absolute paths, parent-directory (`..`) traversal, and symlink escapes.
fn resolve_safe_relative_component_path(module_root: &Path, rel_path: &str, deps_path: &Path) -> Result<PathBuf, String> {
  let trimmed = rel_path.trim();
  if trimmed.is_empty() {
    return Err(format!("E_WASI_COMPOSE: empty `:component` path in {}", deps_path.display()));
  }
  let candidate = Path::new(trimmed);
  if candidate.is_absolute() {
    return Err(format!(
      "E_WASI_COMPOSE: `:component` path `{trimmed}` in {} must be relative to the module root",
      deps_path.display()
    ));
  }
  for comp in candidate.components() {
    match comp {
      PathComponent::Normal(_) | PathComponent::CurDir => {}
      PathComponent::ParentDir | PathComponent::RootDir | PathComponent::Prefix(_) => {
        return Err(format!(
          "E_WASI_COMPOSE: `:component` path `{trimmed}` in {} must not escape the module root",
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
    let canon_root = fs::canonicalize(effective_root).map_err(|e| {
      format!(
        "E_WASI_COMPOSE: failed to canonicalize module root {}: {e}",
        effective_root.display()
      )
    })?;
    let canon_target =
      fs::canonicalize(&joined).map_err(|e| format!("E_WASI_COMPOSE: failed to canonicalize component {}: {e}", joined.display()))?;
    if !canon_target.starts_with(&canon_root) {
      return Err(format!(
        "E_WASI_COMPOSE: `:component` path `{trimmed}` in {} resolves outside the module root",
        deps_path.display()
      ));
    }
    return Ok(canon_target);
  }
  Ok(joined)
}

/// Discover `:wasi-components` provider mappings from `<module_root>/deps.cirru`.
///
/// Supported Cirru EDN shapes for `:wasi-components`:
/// 1. Map keyed by WIT interface string -> `{ :component |relative/path.wasm }` (or bare string path)
/// 2. List of maps `{ :interface |ns:pkg/iface@ver :component |relative/path.wasm }`
pub fn discover_wasi_components_from_deps(module_root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
  let deps_path = module_root.join("deps.cirru");
  if !deps_path.is_file() {
    return Ok(BTreeMap::new());
  }
  let content = fs::read_to_string(&deps_path).map_err(|e| format!("E_WASI_COMPOSE: failed to read {}: {e}", deps_path.display()))?;
  let data = cirru_edn::parse(&content).map_err(|e| format!("E_WASI_COMPOSE: failed to parse {}: {e}", deps_path.display()))?;
  let deps = data
    .view_map()
    .map_err(|e| format!("E_WASI_COMPOSE: invalid manifest {}: {e}", deps_path.display()))?;

  let mut out = BTreeMap::new();
  match deps.get_or_nil("wasi-components") {
    Edn::Nil => Ok(out),
    Edn::Map(entries) => {
      for (key, val) in &entries.0 {
        let Edn::Str(iface) = key else {
          return Err(format!(
            "E_WASI_COMPOSE: invalid `:wasi-components` key `{key}` in {}; expected WIT interface string",
            deps_path.display()
          ));
        };
        parse_wit_interface_path(iface).map_err(|err| {
          format!(
            "E_WASI_COMPOSE: invalid `:wasi-components` interface `{iface}` in {}: {err}",
            deps_path.display()
          )
        })?;
        let rel_path: String = match val {
          Edn::Str(path) => path.to_string(),
          Edn::Map(_) => {
            let entry_view = val.view_map().map_err(|e| {
              format!(
                "E_WASI_COMPOSE: invalid `:wasi-components` entry for `{iface}` in {}: {e}",
                deps_path.display()
              )
            })?;
            match entry_view.get_or_nil("component") {
              Edn::Str(path) => path.to_string(),
              other => {
                return Err(format!(
                  "E_WASI_COMPOSE: `:wasi-components` entry `{iface}` in {} must specify string `:component`, got {other}",
                  deps_path.display()
                ));
              }
            }
          }
          other => {
            return Err(format!(
              "E_WASI_COMPOSE: invalid `:wasi-components` value for `{iface}` in {}; expected map with `:component` or string path, got {other}",
              deps_path.display()
            ));
          }
        };
        let resolved = resolve_safe_relative_component_path(module_root, &rel_path, &deps_path)?;
        out.insert(iface.to_string(), resolved);
      }
      Ok(out)
    }
    Edn::List(items) => {
      for item in &items.0 {
        let entry_view = item.view_map().map_err(|e| {
          format!(
            "E_WASI_COMPOSE: invalid `:wasi-components` list entry in {}: {e}",
            deps_path.display()
          )
        })?;
        let Edn::Str(iface) = entry_view.get_or_nil("interface") else {
          return Err(format!(
            "E_WASI_COMPOSE: `:wasi-components` list entry in {} must specify string `:interface`",
            deps_path.display()
          ));
        };
        parse_wit_interface_path(&iface).map_err(|err| {
          format!(
            "E_WASI_COMPOSE: invalid `:wasi-components` interface `{iface}` in {}: {err}",
            deps_path.display()
          )
        })?;
        let Edn::Str(rel_path) = entry_view.get_or_nil("component") else {
          return Err(format!(
            "E_WASI_COMPOSE: `:wasi-components` list entry `{iface}` in {} must specify string `:component`",
            deps_path.display()
          ));
        };
        let resolved = resolve_safe_relative_component_path(module_root, &rel_path, &deps_path)?;
        out.insert(iface.to_string(), resolved);
      }
      Ok(out)
    }
    other => Err(format!(
      "E_WASI_COMPOSE: invalid `:wasi-components` in {}; expected a map or list, got {other}",
      deps_path.display()
    )),
  }
}

/// Compose a Calcit guest WASI Component with provider WASI Components for any
/// matching WIT interface imports.
///
/// Unmatched imports on the guest (e.g. `wasi:*` or host-provided interfaces) and
/// any unmatched imports required by provider components are automatically lifted
/// as outer imports of the final composed Component.
pub fn compose_wasi_components(guest_bytes: Vec<u8>, providers: &BTreeMap<String, PathBuf>) -> Result<Vec<u8>, String> {
  if providers.is_empty() {
    return Ok(guest_bytes);
  }
  if wasmparser::Parser::is_core_wasm(&guest_bytes) {
    return Err("E_WASI_COMPOSE: cannot compose a core WebAssembly module; build a WASI Component without `--emit-core`".to_owned());
  }

  let err = |e| format!("E_WASI_COMPOSE: {e:#}");
  let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
  let guest = Component::from_bytes(&mut validator, "guest", guest_bytes.clone()).map_err(err)?;

  let mut matched: Vec<(&str, wasm_compose::graph::ImportIndex, &PathBuf)> = Vec::new();
  for (iface, provider_path) in providers {
    if let Some((input_idx, _)) = guest.import_by_name(iface) {
      matched.push((iface.as_str(), input_idx, provider_path));
    }
  }
  if matched.is_empty() {
    return Ok(guest_bytes);
  }

  let mut graph = CompositionGraph::new();
  let mut loaded_providers: HashMap<PathBuf, (InstanceId, HashMap<String, wasm_compose::graph::ExportIndex>)> = HashMap::new();

  for (idx, (iface, _, provider_path)) in matched.iter().enumerate() {
    if !loaded_providers.contains_key(*provider_path) {
      let provider_bytes = fs::read(provider_path).map_err(|e| {
        format!(
          "E_WASI_COMPOSE: failed to read provider component `{}` for interface `{iface}`: {e}",
          provider_path.display()
        )
      })?;
      if wasmparser::Parser::is_core_wasm(&provider_bytes) {
        return Err(format!(
          "E_WASI_COMPOSE: provider `{}` for interface `{iface}` is a core WebAssembly module, expected a WASI Component",
          provider_path.display()
        ));
      }
      let comp_name = format!("provider-{idx}");
      let provider_comp = Component::from_bytes(&mut validator, &comp_name, provider_bytes).map_err(|e| {
        format!(
          "E_WASI_COMPOSE: invalid provider component `{}` for interface `{iface}`: {e:#}",
          provider_path.display()
        )
      })?;

      let mut exports_map = HashMap::new();
      for (export_iface, _, p) in &matched {
        if *p == *provider_path
          && let Some((export_idx, _, _)) = provider_comp.export_by_name(export_iface)
        {
          exports_map.insert((*export_iface).to_owned(), export_idx);
        }
      }

      let comp_id = graph.add_component(provider_comp).map_err(err)?;
      let inst_id = graph.instantiate(comp_id).map_err(err)?;
      loaded_providers.insert((*provider_path).clone(), (inst_id, exports_map));
    }
  }

  let client_comp_id = graph.add_component(guest).map_err(err)?;
  let client_inst_id = graph.instantiate(client_comp_id).map_err(err)?;

  for (iface, input_idx, provider_path) in &matched {
    let (provider_inst_id, exports_map) = loaded_providers.get(*provider_path).expect("provider must have been loaded");
    let Some(&output_idx) = exports_map.get(*iface) else {
      return Err(format!(
        "E_WASI_COMPOSE: provider component `{}` does not export WIT interface `{iface}`",
        provider_path.display()
      ));
    };
    graph
      .connect(*provider_inst_id, Some(output_idx), client_inst_id, *input_idx)
      .map_err(|e| {
        format!(
          "E_WASI_COMPOSE: failed to connect interface `{iface}` from `{}`: {e:#}",
          provider_path.display()
        )
      })?;
  }

  let composed = graph
    .encode(EncodeOptions {
      define_components: true,
      export: Some(client_inst_id),
      // Validate below with WASI 0.3 features enabled because wasm-compose's
      // internal validator defaults to pre-async component model features.
      validate: false,
    })
    .map_err(err)?;
  wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
    .validate_all(&composed)
    .map_err(|e| format!("E_WASI_COMPOSE: composed component failed validation: {e}"))?;
  Ok(composed)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_compose_cli_args_and_rejects_invalid_forms() {
    let (iface, path) = parse_compose_cli_arg("acme:math/ops@0.1.0=./dist/math.wasm").expect("valid compose arg");
    assert_eq!(iface, "acme:math/ops@0.1.0");
    assert_eq!(path, PathBuf::from("./dist/math.wasm"));

    assert!(parse_compose_cli_arg("missing-equals").is_err());
    assert!(parse_compose_cli_arg("=foo.wasm").is_err());
    assert!(parse_compose_cli_arg("acme:math/ops@0.1.0=").is_err());
    assert!(parse_compose_cli_arg("not_a_wit_iface=foo.wasm").is_err());
  }

  #[test]
  fn discovers_wasi_components_from_deps_and_blocks_path_traversal() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dist = tmp.path().join("dist");
    fs::create_dir_all(&dist).expect("create dist");
    let wasm_file = dist.join("math.wasm");
    fs::write(&wasm_file, b"").expect("write dummy wasm");

    fs::write(
      tmp.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |acme:math/ops@0.1.0 $ {}
      :component |dist/math.wasm
"#,
    )
    .expect("write deps.cirru");

    let discovered = discover_wasi_components_from_deps(tmp.path()).expect("discover valid deps.cirru");
    assert_eq!(discovered.len(), 1);
    assert_eq!(
      discovered.get("acme:math/ops@0.1.0").unwrap(),
      &fs::canonicalize(&wasm_file).unwrap()
    );

    // Parent directory traversal must be rejected.
    fs::write(
      tmp.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |acme:math/ops@0.1.0 $ {}
      :component |../escape.wasm
"#,
    )
    .expect("write traversal deps.cirru");
    let err = discover_wasi_components_from_deps(tmp.path()).expect_err("must reject parent dir traversal");
    assert!(err.contains("E_WASI_COMPOSE"), "{err}");

    // Absolute paths must be rejected.
    fs::write(
      tmp.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |acme:math/ops@0.1.0 $ {}
      :component |/tmp/escape.wasm
"#,
    )
    .expect("write absolute deps.cirru");
    let abs_err = discover_wasi_components_from_deps(tmp.path()).expect_err("must reject absolute path");
    assert!(abs_err.contains("E_WASI_COMPOSE"), "{abs_err}");
  }

  #[test]
  fn resolve_safe_relative_component_path_accepts_empty_module_root() {
    let resolved = resolve_safe_relative_component_path(Path::new(""), "Cargo.toml", Path::new("deps.cirru"))
      .expect("empty module_root should normalize to current directory");
    assert!(
      resolved.is_absolute(),
      "resolved path should be canonicalized: {}",
      resolved.display()
    );
    assert!(resolved.ends_with("Cargo.toml"), "unexpected path: {}", resolved.display());
  }
}
