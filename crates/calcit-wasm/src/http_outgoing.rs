use wasm_compose::graph::{Component, CompositionGraph, EncodeOptions};
use wasm_encoder::Section;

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

pub(crate) fn package_wasi_http_component(core: Vec<u8>, has_custom_imports: bool) -> Result<Vec<u8>, String> {
  if core_imports_upstream(&core)? {
    package(core)
  } else if core_imports_module(&core, "wasi:cli/environment@0.2.12")? {
    package_service_component(core)
  } else if has_custom_imports {
    calcit_bindgen::package_wasi_http_service(&core)
  } else {
    calcit_bindgen::package_wasi_http_proxy(&core)
  }
}

fn encode_service_component(mut core: Vec<u8>, err_prefix: &str) -> Result<Vec<u8>, String> {
  wasm_encoder::CustomSection {
    name: "component-type".into(),
    data: include_bytes!("http-service.section").as_slice().into(),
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

pub(crate) fn package_service_component(core: Vec<u8>) -> Result<Vec<u8>, String> {
  encode_service_component(core, "core module does not implement the WASI 0.2 HTTP service Canonical ABI")
}

pub(crate) fn package(core: Vec<u8>) -> Result<Vec<u8>, String> {
  let err = |e| format!("E_WASI_HTTP_UPSTREAM: {e:#}");
  let service = encode_service_component(core, "E_WASI_HTTP_UPSTREAM")?;
  let mut validator = wasmparser::Validator::new();
  let service = Component::from_bytes(&mut validator, "service", service).map_err(err)?;
  let transport = Component::from_bytes(&mut validator, "transport", include_bytes!("http-outgoing.wasm").as_slice()).map_err(err)?;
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
