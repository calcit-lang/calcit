use wasm_compose::graph::{Component, CompositionGraph, EncodeOptions};
use wasm_encoder::Section;
use wasm_encoder::reencode::{ReencodeComponent, RoundtripReencoder};

use crate::Wasi02Version;
use crate::perceus_component::{CabiExportAdapter, CabiImportAdapter};

pub(crate) const MODULE: &str = "calcit:http/upstream@0.1.0";

pub(crate) fn core_imports_module(core: &[u8], module: &str) -> Result<bool, String> {
  for section in wasmparser::Parser::new(0).parse_all(core) {
    match section.map_err(|e| e.to_string())? {
      wasmparser::Payload::ImportSection(imports) => {
        for import in imports.into_imports() {
          if import.map_err(|e| e.to_string())?.module == module {
            return Ok(true);
          }
        }
        break;
      }
      wasmparser::Payload::CodeSectionStart { .. } => break,
      _ => {}
    }
  }
  Ok(false)
}

pub(crate) fn core_imports_upstream(core: &[u8]) -> Result<bool, String> {
  core_imports_module(core, MODULE)
}

pub(crate) fn package_wasi_http_component(
  core: Vec<u8>,
  custom_imports: &[&CabiImportAdapter],
  custom_exports: &[&CabiExportAdapter],
  wasi_version: Wasi02Version,
) -> Result<Vec<u8>, String> {
  let has_dynamic_wit = crate::wit_world::has_dynamic_wit_imports(custom_imports) || !custom_exports.is_empty();
  let has_db_imports = custom_imports.iter().any(|a| a.module != MODULE);
  if core_imports_upstream(&core)? {
    package(core, custom_imports, custom_exports, wasi_version)
  } else if has_dynamic_wit || !wasi_version.is_default() || core_imports_module(&core, "wasi:cli/environment@0.2.12")? {
    package_service_component(core, custom_imports, custom_exports, wasi_version)
  } else if has_db_imports {
    calcit_bindgen::package_wasi_http_service(&core)
  } else {
    calcit_bindgen::package_wasi_http_proxy(&core)
  }
}

fn service_component_metadata(
  custom_imports: &[&CabiImportAdapter],
  custom_exports: &[&CabiExportAdapter],
  wasi_version: Wasi02Version,
) -> Result<Vec<u8>, String> {
  let raw = include_bytes!("http-service.section");
  let has_dynamic_imports = crate::wit_world::has_dynamic_wit_imports(custom_imports);
  let has_dynamic_exports = !custom_exports.is_empty();
  if wasi_version.is_default() && !has_dynamic_imports && !has_dynamic_exports {
    return Ok(raw.to_vec());
  }
  let decoded = wit_component::decode(raw).map_err(|e| format!("failed to decode embedded HTTP service WIT metadata: {e:#}"))?;
  let (mut resolve, world) = match decoded {
    wit_component::DecodedWasm::Component(resolve, world) => (resolve, world),
    wit_component::DecodedWasm::WitPackage(resolve, pkg_id) => {
      let world = resolve
        .select_world(&[pkg_id], Some("outgoing"))
        .map_err(|e| format!("failed to select embedded HTTP service world: {e:#}"))?;
      (resolve, world)
    }
  };
  if !wasi_version.is_default() {
    for (_, pkg) in resolve.packages.iter_mut() {
      if pkg.name.namespace == "wasi"
        && let Some(v) = pkg.name.version.as_mut()
        && v.major == 0
        && v.minor == 2
      {
        v.patch = u64::from(wasi_version.patch());
      }
    }
    resolve.package_names.clear();
    for (id, pkg) in resolve.packages.iter() {
      resolve.package_names.insert(pkg.name.clone(), id);
    }
  }
  if has_dynamic_imports {
    crate::wit_world::assemble_custom_imports_into_world(&mut resolve, world, custom_imports)?;
  }
  if has_dynamic_exports {
    crate::wit_world::assemble_custom_exports_into_world(&mut resolve, world, custom_exports)?;
  }
  wit_component::metadata::encode(&resolve, world, wit_component::StringEncoding::UTF8, None)
    .map_err(|e| format!("failed to re-encode HTTP service WIT metadata for WASI {wasi_version}: {e:#}"))
}

fn rewrite_transport_wasi_version(bytes: &[u8], wasi_version: Wasi02Version) -> Result<Vec<u8>, String> {
  if wasi_version.is_default() {
    return Ok(bytes.to_vec());
  }
  let mut out = wasm_encoder::Component::new();
  let mut depth: usize = 0;
  for payload in wasmparser::Parser::new(0).parse_all(bytes) {
    let payload = payload.map_err(|e| format!("failed to parse embedded HTTP outgoing transport: {e}"))?;
    match &payload {
      wasmparser::Payload::Version { .. } => continue,
      wasmparser::Payload::End(_) => {
        depth = depth.saturating_sub(1);
        continue;
      }
      _ => {}
    }
    let enters_nested = matches!(
      payload,
      wasmparser::Payload::ModuleSection { .. } | wasmparser::Payload::ComponentSection { .. }
    );
    if depth == 0 {
      match payload {
        wasmparser::Payload::ComponentImportSection(reader) => {
          let mut imports = wasm_encoder::ComponentImportSection::new();
          let mut reencoder = RoundtripReencoder;
          for import in reader {
            let import = import.map_err(|e| format!("failed to decode transport component import: {e}"))?;
            let rewritten_name = if let Some(prefix) = import.name.name.strip_suffix("@0.2.12")
              && prefix.starts_with("wasi:")
            {
              format!("{prefix}@{wasi_version}")
            } else {
              import.name.name.to_owned()
            };
            let ty = reencoder
              .component_type_ref(import.ty)
              .map_err(|e| format!("failed to reencode transport import type: {e}"))?;
            imports.import(&rewritten_name, ty);
          }
          out.section(&imports);
        }
        other => {
          if let Some((id, range)) = other.as_section() {
            out.section(&wasm_encoder::RawSection {
              id,
              data: &bytes[range.start as usize..range.end as usize],
            });
          }
        }
      }
    }
    if enters_nested {
      depth += 1;
    }
  }
  Ok(out.finish())
}

fn encode_service_component(
  mut core: Vec<u8>,
  custom_imports: &[&CabiImportAdapter],
  custom_exports: &[&CabiExportAdapter],
  wasi_version: Wasi02Version,
  err_prefix: &str,
) -> Result<Vec<u8>, String> {
  let metadata = service_component_metadata(custom_imports, custom_exports, wasi_version).map_err(|e| format!("{err_prefix}: {e}"))?;
  wasm_encoder::CustomSection {
    name: "component-type".into(),
    data: metadata.into(),
  }
  .append_to(&mut core);
  let err = |e| format!("{err_prefix}: {e:#}");
  wit_component::ComponentEncoder::default()
    .module(&core)
    .map_err(err)?
    .validate(true)
    .encode()
    .map_err(err)
}

pub(crate) fn package_service_component(
  core: Vec<u8>,
  custom_imports: &[&CabiImportAdapter],
  custom_exports: &[&CabiExportAdapter],
  wasi_version: Wasi02Version,
) -> Result<Vec<u8>, String> {
  encode_service_component(
    core,
    custom_imports,
    custom_exports,
    wasi_version,
    &format!("core module does not implement the WASI {wasi_version} HTTP service Canonical ABI"),
  )
}

pub(crate) fn package(
  core: Vec<u8>,
  custom_imports: &[&CabiImportAdapter],
  custom_exports: &[&CabiExportAdapter],
  wasi_version: Wasi02Version,
) -> Result<Vec<u8>, String> {
  let err = |e| format!("E_WASI_HTTP: {e:#}");
  let service = encode_service_component(core, custom_imports, custom_exports, wasi_version, "E_WASI_HTTP")?;
  let transport_bytes = rewrite_transport_wasi_version(include_bytes!("http-outgoing.wasm"), wasi_version)?;
  let mut validator = wasmparser::Validator::new();
  let service = Component::from_bytes(&mut validator, "service", service).map_err(err)?;
  let transport = Component::from_bytes(&mut validator, "transport", transport_bytes).map_err(err)?;
  let (input, _) = service.import_by_name(MODULE).ok_or("missing upstream service import")?;
  let (output, _, _) = transport.export_by_name(MODULE).ok_or("missing upstream transport export")?;
  let mut graph = CompositionGraph::new();
  let provider = graph.add_component(transport).map_err(err)?;
  let client = graph.add_component(service).map_err(err)?;
  let provider = graph.instantiate(provider).map_err(err)?;
  let client = graph.instantiate(client).map_err(err)?;
  graph.connect(provider, Some(output), client, input).map_err(err)?;
  graph
    .encode(EncodeOptions {
      define_components: true,
      export: Some(client),
      validate: true,
    })
    .map_err(err)
}
