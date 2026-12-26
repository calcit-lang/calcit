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

/// Provider WASI Component discovered from `deps.cirru` `:wasi-components` or CLI `--compose`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasiComponentProvider {
  pub path: PathBuf,
  pub sha256: Option<String>,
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

/// Compute the lowercase 64-character hexadecimal FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
  const HEX: &[u8; 16] = b"0123456789abcdef";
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
  let mut out = String::with_capacity(64);
  for word in &state {
    for byte in word.to_be_bytes() {
      out.push(HEX[(byte >> 4) as usize] as char);
      out.push(HEX[(byte & 0x0f) as usize] as char);
    }
  }
  out
}

fn parse_optional_sha256_field(val: &Edn, iface: &str, deps_path: &Path) -> Result<Option<String>, String> {
  match val {
    Edn::Nil => Ok(None),
    Edn::Str(raw) => {
      let lower = raw.trim().to_ascii_lowercase();
      let stripped = lower
        .strip_prefix("sha256:")
        .or_else(|| lower.strip_prefix("sha256="))
        .unwrap_or(lower.as_str());
      if stripped.len() != 64 || !stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
          "E_WASI_COMPOSE: invalid :sha256 for '{iface}' in {}: expected 64-character hex string",
          deps_path.display()
        ));
      }
      Ok(Some(stripped.to_owned()))
    }
    other => Err(format!(
      "E_WASI_COMPOSE: invalid :sha256 for '{iface}' in {}: expected 64-character hex string, got {other}",
      deps_path.display()
    )),
  }
}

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

/// Discover `:wasi-components` provider mappings (including optional `:sha256` digests)
/// from `<module_root>/deps.cirru`.
///
/// Supported Cirru EDN shapes for `:wasi-components`:
/// 1. Map keyed by WIT interface string -> `{ :component |relative/path.wasm :sha256 |<64-hex> }` (or bare string path)
/// 2. List of maps `{ :interface |ns:pkg/iface@ver :component |relative/path.wasm :sha256 |<64-hex> }`
pub fn discover_verified_wasi_components_from_deps(module_root: &Path) -> Result<BTreeMap<String, WasiComponentProvider>, String> {
  let effective_root = if module_root.as_os_str().is_empty() {
    Path::new(".")
  } else {
    module_root
  };
  let deps_path = effective_root.join("deps.cirru");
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
        let (rel_path, sha256) = match val {
          Edn::Str(path) => (path.to_string(), None),
          Edn::Map(_) => {
            let entry_view = val.view_map().map_err(|e| {
              format!(
                "E_WASI_COMPOSE: invalid `:wasi-components` entry for `{iface}` in {}: {e}",
                deps_path.display()
              )
            })?;
            let rel = match entry_view.get_or_nil("component") {
              Edn::Str(path) => path.to_string(),
              other => {
                return Err(format!(
                  "E_WASI_COMPOSE: `:wasi-components` entry `{iface}` in {} must specify string `:component`, got {other}",
                  deps_path.display()
                ));
              }
            };
            let sha = parse_optional_sha256_field(&entry_view.get_or_nil("sha256"), iface, &deps_path)?;
            (rel, sha)
          }
          other => {
            return Err(format!(
              "E_WASI_COMPOSE: invalid `:wasi-components` value for `{iface}` in {}; expected map with `:component` or string path, got {other}",
              deps_path.display()
            ));
          }
        };
        let resolved = resolve_safe_relative_component_path(effective_root, &rel_path, &deps_path)?;
        out.insert(iface.to_string(), WasiComponentProvider { path: resolved, sha256 });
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
        let sha256 = parse_optional_sha256_field(&entry_view.get_or_nil("sha256"), &iface, &deps_path)?;
        let resolved = resolve_safe_relative_component_path(effective_root, &rel_path, &deps_path)?;
        out.insert(iface.to_string(), WasiComponentProvider { path: resolved, sha256 });
      }
      Ok(out)
    }
    other => Err(format!(
      "E_WASI_COMPOSE: invalid `:wasi-components` in {}; expected a map or list, got {other}",
      deps_path.display()
    )),
  }
}

/// Discover `:wasi-components` provider paths from `<module_root>/deps.cirru`
/// (also validating any declared `:sha256` field).
pub fn discover_wasi_components_from_deps(module_root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
  Ok(
    discover_verified_wasi_components_from_deps(module_root)?
      .into_iter()
      .map(|(iface, provider)| (iface, provider.path))
      .collect(),
  )
}

/// Compose a Calcit guest WASI Component with provider WASI Components (without SHA-256 expectations).
pub fn compose_wasi_components(guest_bytes: Vec<u8>, providers: &BTreeMap<String, PathBuf>) -> Result<Vec<u8>, String> {
  let verified: BTreeMap<String, WasiComponentProvider> = providers
    .iter()
    .map(|(iface, path)| {
      (
        iface.clone(),
        WasiComponentProvider {
          path: path.clone(),
          sha256: None,
        },
      )
    })
    .collect();
  compose_verified_wasi_components(guest_bytes, &verified)
}

/// Compose a Calcit guest WASI Component with provider WASI Components for any
/// matching WIT interface imports, enforcing optional `:sha256` integrity digests
/// on matched provider bytes.
///
/// Unmatched imports on the guest (e.g. `wasi:*` or host-provided interfaces) and
/// any unmatched imports required by provider components are automatically lifted
/// as outer imports of the final composed Component.
pub fn compose_verified_wasi_components(
  guest_bytes: Vec<u8>,
  providers: &BTreeMap<String, WasiComponentProvider>,
) -> Result<Vec<u8>, String> {
  if providers.is_empty() {
    return Ok(guest_bytes);
  }
  if wasmparser::Parser::is_core_wasm(&guest_bytes) {
    return Err("E_WASI_COMPOSE: cannot compose a core WebAssembly module; build a WASI Component without `--emit-core`".to_owned());
  }

  let err = |e| format!("E_WASI_COMPOSE: {e:#}");
  let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
  let guest = Component::from_bytes(&mut validator, "guest", guest_bytes.clone()).map_err(err)?;

  let mut matched: Vec<(&str, wasm_compose::graph::ImportIndex, &WasiComponentProvider)> = Vec::new();
  for (iface, provider) in providers {
    if let Some((input_idx, _)) = guest.import_by_name(iface) {
      matched.push((iface.as_str(), input_idx, provider));
    }
  }
  if matched.is_empty() {
    return Ok(guest_bytes);
  }

  type LoadedProviderEntry = (InstanceId, HashMap<String, wasm_compose::graph::ExportIndex>, String);
  let mut graph = CompositionGraph::new();
  let mut loaded_providers: HashMap<PathBuf, LoadedProviderEntry> = HashMap::new();

  for (idx, (iface, _, provider)) in matched.iter().enumerate() {
    let provider_path = &provider.path;
    if !loaded_providers.contains_key(provider_path) {
      let provider_bytes = fs::read(provider_path).map_err(|e| {
        format!(
          "E_WASI_COMPOSE: failed to read provider component `{}` for interface `{iface}`: {e}",
          provider_path.display()
        )
      })?;
      let actual_sha256 = sha256_hex(&provider_bytes);
      if let Some(expected) = provider.sha256.as_deref()
        && actual_sha256 != expected
      {
        return Err(format!(
          "E_WASI_COMPOSE: SHA-256 mismatch for provider component '{}' (interface '{iface}'): expected {expected}, got {actual_sha256}",
          provider_path.display()
        ));
      }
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
        if p.path == *provider_path
          && let Some((export_idx, _, _)) = provider_comp.export_by_name(export_iface)
        {
          exports_map.insert((*export_iface).to_owned(), export_idx);
        }
      }

      let comp_id = graph.add_component(provider_comp).map_err(err)?;
      let inst_id = graph.instantiate(comp_id).map_err(err)?;
      loaded_providers.insert(provider_path.clone(), (inst_id, exports_map, actual_sha256));
    } else if let Some(expected) = provider.sha256.as_deref() {
      let (_, _, actual_sha256) = loaded_providers.get(provider_path).expect("provider must have been loaded");
      if actual_sha256 != expected {
        return Err(format!(
          "E_WASI_COMPOSE: SHA-256 mismatch for provider component '{}' (interface '{iface}'): expected {expected}, got {actual_sha256}",
          provider_path.display()
        ));
      }
    }
  }

  let client_comp_id = graph.add_component(guest).map_err(err)?;
  let client_inst_id = graph.instantiate(client_comp_id).map_err(err)?;

  for (iface, input_idx, provider) in &matched {
    let provider_path = &provider.path;
    let (provider_inst_id, exports_map, _) = loaded_providers.get(provider_path).expect("provider must have been loaded");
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
  fn sha256_hex_matches_fips_180_4_test_vectors() {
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
  fn discovers_verified_sha256_and_rejects_malformed_sha256_in_map_and_list_forms() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dist = tmp.path().join("dist");
    fs::create_dir_all(&dist).expect("create dist");
    let wasm_file = dist.join("math.wasm");
    fs::write(&wasm_file, b"abc").expect("write dummy wasm");
    let canon_wasm = fs::canonicalize(&wasm_file).expect("canon wasm");
    let abc_sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    // Map shape: uppercase + sha256: prefix normalizes to lowercase 64-hex.
    fs::write(
      tmp.path().join("deps.cirru"),
      format!(
        r#"{{}}
  :wasi-components $ {{}}
    |acme:math/ops@0.1.0 $ {{}}
      :component |dist/math.wasm
      :sha256 |SHA256:{}
"#,
        abc_sha.to_ascii_uppercase()
      ),
    )
    .expect("write valid map deps.cirru");
    let map_res = discover_verified_wasi_components_from_deps(tmp.path()).expect("valid map sha256");
    assert_eq!(
      map_res.get("acme:math/ops@0.1.0"),
      Some(&WasiComponentProvider {
        path: canon_wasm.clone(),
        sha256: Some(abc_sha.to_owned()),
      })
    );

    // List shape: valid 64-hex `:sha256`.
    fs::write(
      tmp.path().join("deps.cirru"),
      format!(
        r#"{{}}
  :wasi-components $ []
    {{}}
      :interface |acme:math/ops@0.1.0
      :component |dist/math.wasm
      :sha256 |{abc_sha}
"#
      ),
    )
    .expect("write valid list deps.cirru");
    let list_res = discover_verified_wasi_components_from_deps(tmp.path()).expect("valid list sha256");
    assert_eq!(
      list_res.get("acme:math/ops@0.1.0"),
      Some(&WasiComponentProvider {
        path: canon_wasm,
        sha256: Some(abc_sha.to_owned()),
      })
    );

    // Malformed hex string in Map shape.
    fs::write(
      tmp.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ {}
    |acme:math/ops@0.1.0 $ {}
      :component |dist/math.wasm
      :sha256 |not-hex
"#,
    )
    .expect("write malformed hex deps.cirru");
    let bad_hex_err = discover_verified_wasi_components_from_deps(tmp.path()).expect_err("must reject malformed hex");
    assert!(
      bad_hex_err.contains("E_WASI_COMPOSE: invalid :sha256 for 'acme:math/ops@0.1.0'"),
      "{bad_hex_err}"
    );
    assert!(bad_hex_err.contains("expected 64-character hex string"), "{bad_hex_err}");

    // Non-string `:sha256` in List shape.
    fs::write(
      tmp.path().join("deps.cirru"),
      r#"{}
  :wasi-components $ []
    {}
      :interface |acme:math/ops@0.1.0
      :component |dist/math.wasm
      :sha256 12345
"#,
    )
    .expect("write non-string sha256 deps.cirru");
    let non_str_err = discover_verified_wasi_components_from_deps(tmp.path()).expect_err("must reject non-string sha256");
    assert!(
      non_str_err.contains("E_WASI_COMPOSE: invalid :sha256 for 'acme:math/ops@0.1.0'"),
      "{non_str_err}"
    );
    assert!(non_str_err.contains("expected 64-character hex string"), "{non_str_err}");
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
