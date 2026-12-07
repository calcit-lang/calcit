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

fn is_valid_header_struct(ty: &ComponentAbiType) -> bool {
  let ComponentAbiType::Struct(header) = ty else {
    return false;
  };
  let [h0, h1] = header.fields.as_slice() else {
    return false;
  };
  matches!(
    (h0.name.as_str(), &h0.value_type, h1.name.as_str(), &h1.value_type),
    ("name", ComponentAbiType::String, "value", ComponentAbiType::Buffer)
  )
}

pub(super) fn validate(adapter: &ComponentImportAdapter) -> Result<(), String> {
  use CalcitNumericRefinement::{UInt16, UInt32};
  use ComponentAbiType::*;
  let error = || {
    format!(
      "E_WASI_HTTP_UPSTREAM: {} must match synchronous {MODULE}.send (method, path, body, timeout-ms, max-response-bytes), {MODULE}.send-with-headers (method, path, headers, body, timeout-ms, max-response-bytes), or {MODULE}.send-to (upstream, method, path, headers, body, timeout-ms, max-response-bytes) -> Result<Response,Failure>",
      adapter.definition
    )
  };
  let method = match (adapter.symbol.as_str(), adapter.parameters.as_slice()) {
    ("send", [Enum(method), String, Buffer, Numeric(UInt32), Numeric(UInt32)]) => method,
    ("send-with-headers", [Enum(method), String, List(req_header), Buffer, Numeric(UInt32), Numeric(UInt32)])
      if is_valid_header_struct(req_header.as_ref()) =>
    {
      method
    }
    (
      "send-to",
      [
        String,
        Enum(method),
        String,
        List(req_header),
        Buffer,
        Numeric(UInt32),
        Numeric(UInt32),
      ],
    ) if is_valid_header_struct(req_header.as_ref()) => method,
    _ => return Err(error()),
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
  if !is_valid_header_struct(items.as_ref()) {
    return Err(error());
  }
  if adapter.invocation != ComponentAbiInvocation::Sync
    || [body, headers, status].map(|s| s.as_str()) != ["body", "headers", "status"]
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

#[cfg(test)]
mod tests {
  use super::*;

  fn method_abi() -> ComponentAbiType {
    ComponentAbiType::Enum(ComponentEnumType {
      id: "app.main/Method".into(),
      variants: vec![
        ComponentEnumVariant {
          tag: "get".into(),
          payload: vec![],
          internal_index: 0,
        },
        ComponentEnumVariant {
          tag: "post".into(),
          payload: vec![],
          internal_index: 1,
        },
      ],
    })
  }

  fn header_abi() -> ComponentAbiType {
    ComponentAbiType::Struct(ComponentStructType {
      id: "app.main/Header".into(),
      tag: "Header".into(),
      fields: vec![
        ComponentStructField {
          name: "name".into(),
          value_type: ComponentAbiType::String,
          internal_index: 0,
        },
        ComponentStructField {
          name: "value".into(),
          value_type: ComponentAbiType::Buffer,
          internal_index: 1,
        },
      ],
    })
  }

  fn response_result_abi() -> ComponentAbiType {
    ComponentAbiType::Result(
      Box::new(ComponentAbiType::Struct(ComponentStructType {
        id: "app.main/Response".into(),
        tag: "Response".into(),
        fields: vec![
          ComponentStructField {
            name: "body".into(),
            value_type: ComponentAbiType::Buffer,
            internal_index: 0,
          },
          ComponentStructField {
            name: "headers".into(),
            value_type: ComponentAbiType::List(Box::new(header_abi())),
            internal_index: 1,
          },
          ComponentStructField {
            name: "status".into(),
            value_type: ComponentAbiType::Numeric(CalcitNumericRefinement::UInt16),
            internal_index: 2,
          },
        ],
      })),
      Box::new(ComponentAbiType::Enum(ComponentEnumType {
        id: "app.main/Failure".into(),
        variants: vec![
          ComponentEnumVariant {
            tag: "capability-denied".into(),
            payload: vec![],
            internal_index: 0,
          },
          ComponentEnumVariant {
            tag: "deadline".into(),
            payload: vec![],
            internal_index: 1,
          },
          ComponentEnumVariant {
            tag: "invalid-limit".into(),
            payload: vec![],
            internal_index: 2,
          },
          ComponentEnumVariant {
            tag: "invalid-target".into(),
            payload: vec![],
            internal_index: 3,
          },
          ComponentEnumVariant {
            tag: "request-too-large".into(),
            payload: vec![],
            internal_index: 4,
          },
          ComponentEnumVariant {
            tag: "response-too-large".into(),
            payload: vec![],
            internal_index: 5,
          },
          ComponentEnumVariant {
            tag: "transport".into(),
            payload: vec![ComponentAbiType::String],
            internal_index: 6,
          },
        ],
      })),
    )
  }

  fn make_adapter(symbol: &str, parameters: Vec<ComponentAbiType>) -> ComponentImportAdapter {
    let source_arity = parameters.len() as u32;
    ComponentImportAdapter {
      definition: format!("app.main/{symbol}"),
      module: MODULE.into(),
      symbol: symbol.into(),
      raw_index: 0,
      source_arity,
      invocation: ComponentAbiInvocation::Sync,
      parameters,
      result: response_result_abi(),
    }
  }

  #[test]
  fn validates_send_and_send_with_headers_signatures() {
    use CalcitNumericRefinement::UInt32;
    use ComponentAbiType::*;

    let send = make_adapter("send", vec![method_abi(), String, Buffer, Numeric(UInt32), Numeric(UInt32)]);
    assert!(validate(&send).is_ok());

    let send_with_headers = make_adapter(
      "send-with-headers",
      vec![
        method_abi(),
        String,
        List(Box::new(header_abi())),
        Buffer,
        Numeric(UInt32),
        Numeric(UInt32),
      ],
    );
    assert!(validate(&send_with_headers).is_ok());

    let send_to = make_adapter(
      "send-to",
      vec![
        String,
        method_abi(),
        String,
        List(Box::new(header_abi())),
        Buffer,
        Numeric(UInt32),
        Numeric(UInt32),
      ],
    );
    assert!(validate(&send_to).is_ok());

    let bad_send_to_upstream = make_adapter(
      "send-to",
      vec![
        Numeric(UInt32),
        method_abi(),
        String,
        List(Box::new(header_abi())),
        Buffer,
        Numeric(UInt32),
        Numeric(UInt32),
      ],
    );
    assert!(validate(&bad_send_to_upstream).unwrap_err().contains("E_WASI_HTTP_UPSTREAM"));

    let bad_send_to_header = make_adapter(
      "send-to",
      vec![
        String,
        method_abi(),
        String,
        List(Box::new(String)),
        Buffer,
        Numeric(UInt32),
        Numeric(UInt32),
      ],
    );
    assert!(validate(&bad_send_to_header).unwrap_err().contains("E_WASI_HTTP_UPSTREAM"));

    let bad_header = make_adapter(
      "send-with-headers",
      vec![
        method_abi(),
        String,
        List(Box::new(String)),
        Buffer,
        Numeric(UInt32),
        Numeric(UInt32),
      ],
    );
    assert!(validate(&bad_header).unwrap_err().contains("E_WASI_HTTP_UPSTREAM"));

    let bad_symbol = make_adapter("send-other", vec![method_abi(), String, Buffer, Numeric(UInt32), Numeric(UInt32)]);
    assert!(validate(&bad_symbol).unwrap_err().contains("E_WASI_HTTP_UPSTREAM"));
  }
}
