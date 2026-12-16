use std::collections::{BTreeMap, BTreeSet};

use cirru_edn::Edn;
use cirru_parser::Cirru;

use super::lowering::canonical_edn_display;
use super::types::{collect_local_type_declarations, convert_reachable_declarations, convert_signature};
use super::{
  COMPONENT_INTERFACE_IR_VERSION, ComponentDefinitionIr, ComponentDirection, ComponentExportReport, ComponentInterfaceDocument,
  ComponentInvocation, FfiDefinitionStatus, FfiFunctionSignatureIr, FfiInterfaceDiagnostic, FfiTypeDeclarationIr, FfiTypeIr,
  append_report_diagnostics, build_summary, component_diagnostic, componentize_diagnostic, compute_revision,
  finalize_definition_status, format_report_header,
};
use crate::calcit::{Calcit, CalcitTypeAnnotation};
use crate::data::cirru::code_to_calcit;
use crate::snapshot::Snapshot;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ComponentBinding {
  direction: ComponentDirection,
  module: Option<String>,
  symbol: String,
}

fn component_binding(
  code: &Cirru,
  ffi: Option<&Edn>,
  namespace: &str,
  name: &str,
) -> Option<Result<ComponentBinding, FfiInterfaceDiagnostic>> {
  let definition = format!("{namespace}/{name}");
  let Cirru::List(items) = code else {
    return None;
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return None;
  };
  match head.rsplit('/').next().unwrap_or(head) {
    "defwasm-export" => {
      let default_symbol = items
        .get(1)
        .and_then(|item| match item {
          Cirru::Leaf(name) => Some(name.to_string()),
          Cirru::List(_) => None,
        })
        .unwrap_or_else(|| name.to_owned());
      let wasm_binding = match ffi.map(|meta| crate::snapshot::parse_wasm_export_binding(meta, &definition)) {
        Some(Ok(binding)) => binding.unwrap_or_default(),
        Some(Err(reason)) => {
          return Some(Err(component_diagnostic(
            &definition,
            "binding",
            "E_COMPONENT_IR_CONTRACT",
            reason,
            "Use `:ffi $ {} (:wasm $ {} (:interface |namespace:package/interface@0.1.0) (:symbol |export-name))`.",
          )));
        }
        None => Default::default(),
      };
      Some(Ok(ComponentBinding {
        direction: ComponentDirection::Export,
        module: wasm_binding.interface,
        symbol: wasm_binding.symbol.unwrap_or(default_symbol),
      }))
    }
    "defwasm-import" => {
      let binding = match code_to_calcit(code, namespace, name, vec![]) {
        Ok(Calcit::List(items)) => match items.iter().skip(3).collect::<Vec<_>>().as_slice() {
          [Calcit::Str(module), Calcit::Str(symbol)] => Some((module.to_string(), symbol.to_string())),
          _ => None,
        },
        _ => None,
      };
      Some(match binding {
        Some((module, symbol)) if !module.is_empty() && !symbol.is_empty() => Ok(ComponentBinding {
          direction: ComponentDirection::Import,
          module: Some(module),
          symbol,
        }),
        _ => Err(component_diagnostic(
          &definition,
          "binding",
          "E_COMPONENT_IR_CONTRACT",
          "Component imports require exactly two non-empty literal strings for the WASM module and symbol.",
          "Use `defwasm-import name (args) |module |symbol`.",
        )),
      })
    }
    _ => None,
  }
}

fn declaration_has_type_parameters(declaration: &FfiTypeDeclarationIr) -> bool {
  match declaration {
    FfiTypeDeclarationIr::Struct { type_parameters, .. } | FfiTypeDeclarationIr::Enum { type_parameters, .. } => {
      !type_parameters.is_empty()
    }
    FfiTypeDeclarationIr::Union { .. } => false,
  }
}

fn component_has_non_fixed_arity(code: &Cirru) -> bool {
  matches!(
    code,
    Cirru::List(items)
      if matches!(items.get(2), Some(Cirru::List(parameters)) if parameters.iter().any(|parameter| matches!(parameter, Cirru::Leaf(value) if matches!(value.as_ref(), "?" | "&"))))
  )
}

fn type_contains_readable_byte_stream(type_ir: &FfiTypeIr) -> bool {
  match type_ir {
    FfiTypeIr::ReadableByteStream => true,
    FfiTypeIr::List { item } | FfiTypeIr::Option { item } => type_contains_readable_byte_stream(item),
    FfiTypeIr::Tuple { items } => items.iter().any(type_contains_readable_byte_stream),
    FfiTypeIr::Result { ok, error } => type_contains_readable_byte_stream(ok) || type_contains_readable_byte_stream(error),
    FfiTypeIr::Struct { arguments, .. } | FfiTypeIr::Enum { arguments, .. } => arguments.iter().any(type_contains_readable_byte_stream),
    FfiTypeIr::Unit
    | FfiTypeIr::Bool
    | FfiTypeIr::Number
    | FfiTypeIr::Int8
    | FfiTypeIr::UInt8
    | FfiTypeIr::Int16
    | FfiTypeIr::UInt16
    | FfiTypeIr::Int32
    | FfiTypeIr::UInt32
    | FfiTypeIr::Int64
    | FfiTypeIr::UInt64
    | FfiTypeIr::Float32
    | FfiTypeIr::Float64
    | FfiTypeIr::Char
    | FfiTypeIr::String
    | FfiTypeIr::Buffer
    | FfiTypeIr::FfiResource
    | FfiTypeIr::Union { .. }
    | FfiTypeIr::TypeParameter { .. } => false,
  }
}

fn validate_component_stream_signature(
  definition: &str,
  binding: &ComponentBinding,
  invocation: ComponentInvocation,
  signature: &FfiFunctionSignatureIr,
) -> Vec<FfiInterfaceDiagnostic> {
  let stream_parameters = signature
    .parameters
    .iter()
    .filter(|parameter| type_contains_readable_byte_stream(&parameter.type_ir))
    .collect::<Vec<_>>();
  if stream_parameters.is_empty() && !type_contains_readable_byte_stream(&signature.result) {
    return Vec::new();
  }

  let mut diagnostics = Vec::new();
  if binding.direction != ComponentDirection::Export {
    diagnostics.push(component_diagnostic(
      definition,
      "logical_schema.parameters",
      "E_COMPONENT_IR_CONTRACT",
      "ReadableByteStream is initially supported only as a Component export parameter.",
      "Move stream production and imported stream functions behind a handwritten host adapter; keep this binding as an async defwasm-export consumer.",
    ));
  }
  if invocation != ComponentInvocation::Async {
    diagnostics.push(component_diagnostic(
      definition,
      "logical_schema.invocation",
      "E_COMPONENT_IR_CONTRACT",
      "ReadableByteStream requires an async Component export so blocked reads and cancellation remain below the Calcit surface.",
      "Mark the function schema with :async true.",
    ));
  }
  for parameter in stream_parameters {
    if parameter.type_ir != FfiTypeIr::ReadableByteStream {
      diagnostics.push(component_diagnostic(
        definition,
        format!("signature.parameters.{}.type", parameter.position),
        "E_COMPONENT_IR_CONTRACT",
        "ReadableByteStream must be a direct parameter; nested stream ownership is not supported.",
        "Use one direct ReadableByteStream parameter. General Stream<T>, optional streams, collections of streams, and nominal nesting remain unsupported.",
      ));
    }
  }
  if type_contains_readable_byte_stream(&signature.result) {
    diagnostics.push(component_diagnostic(
      definition,
      "signature.result",
      "E_COMPONENT_IR_CONTRACT",
      "ReadableByteStream cannot be returned from the scoped consumer.",
      "Return the typed consumer result instead; the adapter owns cancellation and exactly-once readable-end drop.",
    ));
  }
  diagnostics
}

pub fn export_component_snapshot(snapshot: &Snapshot, namespace: Option<&str>) -> Result<ComponentExportReport, String> {
  let local_declarations = collect_local_type_declarations(snapshot);
  let mut candidates = snapshot
    .files
    .iter()
    .filter(|(ns, _)| namespace.is_none_or(|filter| ns.as_str() == filter))
    .flat_map(|(ns, file)| {
      file.defs.iter().filter_map(move |(name, entry)| {
        component_binding(&entry.code, entry.ffi.as_ref(), ns, name).map(|binding| (ns, name, entry, binding))
      })
    })
    .collect::<Vec<_>>();
  candidates.sort_unstable_by(|left, right| (left.0, left.1).cmp(&(right.0, right.1)));

  let mut definitions = Vec::with_capacity(candidates.len());
  let mut interface_declarations = BTreeMap::new();
  let mut diagnostics = Vec::new();
  for (namespace, name, entry, binding) in candidates {
    let id = format!("{namespace}/{name}");
    let definition_diagnostic_start = diagnostics.len();
    let binding = match binding {
      Ok(binding) => binding,
      Err(error) => {
        diagnostics.push(error);
        ComponentBinding {
          direction: ComponentDirection::Import,
          module: None,
          symbol: name.to_owned(),
        }
      }
    };
    let mut required = BTreeSet::new();
    if component_has_non_fixed_arity(&entry.code) {
      diagnostics.push(component_diagnostic(
        &id,
        "logical_schema.parameters",
        "E_COMPONENT_IR_CONTRACT",
        "Optional and rest parameters cannot cross a Component boundary.",
        "Expose a fixed-arity function and use an explicit Option or List parameter.",
      ));
    }
    let mut signature = match convert_signature(entry, &id, namespace, &local_declarations, &mut required, true, false) {
      Ok(signature) => Some(signature),
      Err(errors) => {
        diagnostics.extend(errors.into_iter().map(componentize_diagnostic));
        None
      }
    };
    if let Some(converted) = &signature {
      let invocation = match entry.schema.as_ref() {
        CalcitTypeAnnotation::Fn(signature) if signature.is_async_invocation() => ComponentInvocation::Async,
        _ => ComponentInvocation::Sync,
      };
      let stream_diagnostics = validate_component_stream_signature(&id, &binding, invocation, converted);
      if !stream_diagnostics.is_empty() {
        diagnostics.extend(stream_diagnostics);
        signature = None;
      }
    }
    if signature.is_some() {
      let (declarations, declaration_diagnostics) =
        convert_reachable_declarations(&id, &local_declarations, &mut required, false, true);
      if !declaration_diagnostics.is_empty() {
        diagnostics.extend(declaration_diagnostics.into_iter().map(componentize_diagnostic));
        signature = None;
      } else if declarations.iter().any(declaration_has_type_parameters) {
        diagnostics.push(component_diagnostic(
          &id,
          "declarations",
          "E_COMPONENT_IR_CONTRACT",
          "Generic nominal declarations must be monomorphized before crossing a Component boundary.",
          "Expose a non-generic transport Struct or Enum with concrete field and payload types.",
        ));
        signature = None;
      } else {
        for declaration in declarations {
          interface_declarations.insert(declaration.id().to_owned(), declaration);
        }
      }
    }
    let (status, diagnostic_codes) = finalize_definition_status(&diagnostics[definition_diagnostic_start..]);
    definitions.push(ComponentDefinitionIr {
      id,
      namespace: namespace.to_owned(),
      name: name.to_owned(),
      doc: entry.doc.clone(),
      logical_schema: canonical_edn_display(&entry.schema.to_type_edn()),
      direction: binding.direction,
      invocation: match entry.schema.as_ref() {
        CalcitTypeAnnotation::Fn(signature) if signature.is_async_invocation() => ComponentInvocation::Async,
        _ => ComponentInvocation::Sync,
      },
      module: binding.module,
      symbol: binding.symbol,
      signature,
      status,
      diagnostic_codes,
    });
  }

  let mut bindings: BTreeMap<(ComponentDirection, Option<String>, String), Vec<usize>> = BTreeMap::new();
  for (index, definition) in definitions.iter().enumerate() {
    bindings
      .entry((definition.direction, definition.module.clone(), definition.symbol.clone()))
      .or_default()
      .push(index);
  }
  for ((direction, module, symbol), indices) in bindings {
    if indices.len() < 2 {
      continue;
    }
    let ids = indices
      .iter()
      .map(|index| definitions[*index].id.as_str())
      .collect::<Vec<_>>()
      .join(", ");
    for index in indices {
      let definition = &mut definitions[index];
      let code = "E_COMPONENT_IR_CONTRACT";
      definition.status = FfiDefinitionStatus::Unsupported;
      if !definition.diagnostic_codes.iter().any(|item| item == code) {
        definition.diagnostic_codes.push(code.to_owned());
        definition.diagnostic_codes.sort_unstable();
      }
      diagnostics.push(component_diagnostic(
        &definition.id,
        "binding.symbol",
        code,
        format!(
          "Duplicate {:?} binding `{}/{symbol}` is declared by: {ids}.",
          direction,
          module.as_deref().unwrap_or("<world>")
        ),
        "Give every Component import/export binding a unique module and symbol identity.",
      ));
    }
  }

  let supported = definitions
    .iter()
    .filter(|definition| definition.status == FfiDefinitionStatus::Supported)
    .count();
  let interface = ComponentInterfaceDocument {
    version: COMPONENT_INTERFACE_IR_VERSION,
    package: snapshot.package.clone(),
    package_version: snapshot.version.clone(),
    declarations: interface_declarations.into_values().collect(),
    definitions,
  };
  let summary = build_summary(interface.definitions.len(), supported, diagnostics.len());
  let revision = compute_revision(&interface, &diagnostics, "Component Interface IR")?;
  Ok(ComponentExportReport {
    revision,
    interface,
    summary,
    diagnostics,
  })
}

pub fn format_component_human_report(report: &ComponentExportReport) -> String {
  let mut output = format_report_header(
    "Calcit Component Interface IR",
    report.interface.version,
    &report.interface.package,
    &report.interface.package_version,
    &report.revision,
    report.interface.declarations.len(),
    &report.summary,
  );
  for definition in &report.interface.definitions {
    output.push_str(&format!(
      "- {} [{}] direction={:?} invocation={} module={} symbol={}\n",
      definition.id,
      definition.status.as_str(),
      definition.direction,
      match definition.invocation {
        ComponentInvocation::Sync => "sync",
        ComponentInvocation::Async => "async",
      },
      definition.module.as_deref().unwrap_or("<world>"),
      definition.symbol,
    ));
  }
  append_report_diagnostics(&mut output, &report.diagnostics);
  output
}
