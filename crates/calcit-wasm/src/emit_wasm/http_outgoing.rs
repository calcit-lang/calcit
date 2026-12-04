use super::*;
use wasm_compose::graph::{Component, CompositionGraph, EncodeOptions};
use wasm_encoder::Section;

pub(super) const MODULE: &str = "calcit:http/upstream@0.1.0";

pub(super) fn core_imports_module(core: &[u8], module: &str) -> Result<bool, String> {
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

pub(super) fn core_imports_upstream(core: &[u8]) -> Result<bool, String> {
  core_imports_module(core, MODULE)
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

pub(super) fn package_service_component(core: Vec<u8>) -> Result<Vec<u8>, String> {
  encode_service_component(core, "core module does not implement the WASI 0.2 HTTP service Canonical ABI")
}

pub(super) fn package(core: Vec<u8>) -> Result<Vec<u8>, String> {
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

pub(super) fn validate(adapter: &ComponentImportAdapter) -> Result<(), String> {
  use CalcitNumericRefinement::{UInt16, UInt32};
  use ComponentAbiType::*;
  let error = || {
    format!(
      "E_WASI_HTTP_UPSTREAM: {} must match the synchronous {MODULE}.send signature (method, path, body, timeout-ms, max-response-bytes) -> Result<Response,Failure>",
      adapter.definition
    )
  };
  let [Enum(method), String, Buffer, Numeric(UInt32), Numeric(UInt32)] = adapter.parameters.as_slice() else {
    return Err(error());
  };
  let Result(ok, fail) = &adapter.result else {
    return Err(error());
  };
  let (Struct(response), Enum(failure)) = (ok.as_ref(), fail.as_ref()) else {
    return Err(error());
  };
  let [f0, f1, f2] = response.fields.as_slice() else {
    return Err(error());
  };
  let (body, Buffer, headers, List(items), status, Numeric(UInt16)) =
    (&f0.name, &f0.value_type, &f1.name, &f1.value_type, &f2.name, &f2.value_type)
  else {
    return Err(error());
  };
  let Struct(header) = items.as_ref() else {
    return Err(error());
  };
  let [h0, h1] = header.fields.as_slice() else {
    return Err(error());
  };
  let (name, String, value, Buffer) = (&h0.name, &h0.value_type, &h1.name, &h1.value_type) else {
    return Err(error());
  };
  if adapter.symbol != "send"
    || adapter.invocation != ComponentAbiInvocation::Sync
    || [body, headers, status, name, value].map(|s| s.as_str()) != ["body", "headers", "status", "name", "value"]
    || !method
      .variants
      .iter()
      .map(|v| (v.tag.as_str(), v.payload.as_slice()))
      .eq([("get", &[][..]), ("post", &[][..])])
    || !failure.variants.iter().map(|v| (v.tag.as_str(), v.payload.as_slice())).eq([
      ("capability-denied", &[][..]),
      ("deadline", &[][..]),
      ("invalid-limit", &[][..]),
      ("invalid-target", &[][..]),
      ("request-too-large", &[][..]),
      ("response-too-large", &[][..]),
      ("transport", &[String][..]),
    ])
  {
    return Err(error());
  }
  Ok(())
}
