use std::collections::{BTreeMap, BTreeSet};

use cirru_edn::Edn;

use super::types::{collect_local_type_declarations, convert_reachable_declarations, convert_signature};
use super::{
  FFI_INTERFACE_IR_VERSION, FfiDefinitionIr, FfiDefinitionStatus, FfiExportReport, FfiInterfaceDiagnostic, FfiInterfaceDocument,
  FfiLoweringIr, append_report_diagnostics, build_summary, compute_revision, diagnostic, finalize_definition_status,
  format_report_header,
};
use crate::snapshot::Snapshot;

fn metadata_value<'a>(metadata: &'a Edn, key: &str) -> Option<&'a Edn> {
  match metadata {
    Edn::Struct(value) => value.pairs.iter().find(|(field, _)| field.ref_str() == key).map(|(_, value)| value),
    Edn::Map(value) => value.get(&Edn::tag(key)),
    _ => None,
  }
}

pub(super) fn canonical_edn_display(value: &Edn) -> String {
  match value {
    Edn::List(items) => {
      let values = items.iter().map(canonical_edn_display).collect::<Vec<_>>().join(" ");
      if values.is_empty() {
        "([])".to_owned()
      } else {
        format!("([] {values})")
      }
    }
    Edn::Set(items) => {
      let mut values = items.0.iter().map(canonical_edn_display).collect::<Vec<_>>();
      values.sort_unstable();
      if values.is_empty() {
        "(#{})".to_owned()
      } else {
        format!("(#{{}} {})", values.join(" "))
      }
    }
    Edn::Map(items) => {
      let mut pairs = items
        .0
        .iter()
        .map(|(key, value)| (canonical_edn_display(key), canonical_edn_display(value)))
        .collect::<Vec<_>>();
      pairs.sort_unstable();
      let entries = pairs
        .into_iter()
        .map(|(key, value)| format!("({key} {value})"))
        .collect::<Vec<_>>()
        .join(" ");
      if entries.is_empty() {
        "({})".to_owned()
      } else {
        format!("({{}} {entries})")
      }
    }
    Edn::Struct(value) => {
      let mut pairs = value
        .pairs
        .iter()
        .map(|(field, value)| (field.ref_str(), canonical_edn_display(value)))
        .collect::<Vec<_>>();
      pairs.sort_unstable();
      let entries = pairs
        .into_iter()
        .map(|(field, value)| format!("(:{field} {value})"))
        .collect::<Vec<_>>()
        .join(" ");
      if entries.is_empty() {
        format!("(%{{}} '{})", value.name)
      } else {
        format!("(%{{}} '{} {entries})", value.name)
      }
    }
    Edn::Enum(value) => {
      let extra = value.extra.iter().map(canonical_edn_display).collect::<Vec<_>>().join(" ");
      let prefix = match &value.type_name {
        Some(type_name) => format!("(%:: '{type_name} '{}", value.variant),
        None => format!("(:: '{}", value.variant),
      };
      if extra.is_empty() {
        format!("{prefix})")
      } else {
        format!("{prefix} {extra})")
      }
    }
    Edn::Atom(value) => format!("(atom {})", canonical_edn_display(value)),
    _ => value.to_string(),
  }
}

/// External-object traits describe host capabilities for static member checks;
/// they are not callable lowering entries for Interface IR.
fn is_external_object_contract(metadata: &Edn) -> bool {
  match metadata_value(metadata, "kind") {
    Some(Edn::Tag(value)) => matches!(value.ref_str(), "external-object" | "external-union"),
    Some(Edn::Str(value) | Edn::Symbol(value)) => matches!(value.trim_start_matches(':'), "external-object" | "external-union"),
    _ => false,
  }
}

fn is_ffi_boundary_candidate(metadata: &Edn) -> bool {
  match metadata {
    Edn::Map(_) | Edn::Struct(_) if is_external_object_contract(metadata) => false,
    Edn::Map(_) | Edn::Struct(_) => ["backend", "target", "kind", "symbol", "invoke", "transport"]
      .iter()
      .any(|key| metadata_value(metadata, key).is_some()),
    _ => true,
  }
}

fn scalar_metadata(metadata: &Edn, key: &str, definition: &str, diagnostics: &mut Vec<FfiInterfaceDiagnostic>) -> Option<String> {
  let value = metadata_value(metadata, key)?;
  match value {
    Edn::Tag(value) => Some(value.ref_str().to_owned()),
    Edn::Str(value) | Edn::Symbol(value) => Some(value.trim_start_matches(':').to_owned()),
    _ => {
      diagnostics.push(diagnostic(
        definition,
        format!("lowering.{key}"),
        "E_FFI_IR_DECLARATION",
        format!("FFI lowering field `{key}` must be a tag, symbol, or string."),
        "Use a stable scalar value in `:ffi` metadata so generators can compare it deterministically.",
      ));
      None
    }
  }
}

fn is_portable_c_identifier(value: &str) -> bool {
  let mut chars = value.chars();
  let Some(first) = chars.next() else {
    return false;
  };
  (first == '_' || first.is_ascii_alphabetic())
    && chars.all(|character| character == '_' || character.is_ascii_alphanumeric())
    && !["_calcit_ffi_v1", "_calcit_ffi_async_v1", "_calcit_ffi_blocking_v1"]
      .iter()
      .any(|suffix| value.ends_with(suffix))
}

fn validate_lowering_contract(definition: &str, lowering: &FfiLoweringIr, diagnostics: &mut Vec<FfiInterfaceDiagnostic>) {
  match lowering.backend.as_deref() {
    None => {}
    Some("native") => {
      if let Some(target) = lowering.target.as_deref()
        && target != "native"
      {
        diagnostics.push(diagnostic(
          definition,
          "lowering.target",
          "E_FFI_IR_DECLARATION",
          format!("Native FFI lowering cannot target `{target}`."),
          "Omit `:target` for the current native host or use `:target :native`; browser/node targets belong to the JS backend.",
        ));
      }

      match lowering.symbol.as_deref() {
        None => diagnostics.push(diagnostic(
          definition,
          "lowering.symbol",
          "E_FFI_IR_DECLARATION",
          "Native FFI lowering does not declare a base symbol.",
          "Declare a portable C identifier such as `:symbol |read_file`; Calcit derives the versioned protocol suffix.",
        )),
        Some(symbol) if !is_portable_c_identifier(symbol) => diagnostics.push(diagnostic(
          definition,
          "lowering.symbol",
          "E_FFI_IR_DECLARATION",
          format!("Native FFI base symbol `{symbol}` is not a portable C identifier."),
          "Use ASCII letters, digits, and underscores, beginning with a letter or underscore; do not include a protocol suffix.",
        )),
        Some(_) => {}
      }

      let invoke_known = match lowering.invoke.as_deref() {
        None => {
          diagnostics.push(diagnostic(
            definition,
            "lowering.invoke",
            "E_FFI_IR_DECLARATION",
            "Native FFI lowering does not declare an invocation mode.",
            "Declare `:invoke :sync`, `:invoke :async`, or `:invoke :blocking-callback`.",
          ));
          false
        }
        Some("sync" | "async" | "blocking-callback") => true,
        Some(invoke) => {
          diagnostics.push(diagnostic(
            definition,
            "lowering.invoke",
            "E_FFI_IR_DECLARATION",
            format!("Native FFI invocation mode `{invoke}` is not supported."),
            "Use one of the published native invocation modes: sync, async, or blocking-callback.",
          ));
          false
        }
      };

      let transport_known = match lowering.transport.as_deref() {
        None => {
          diagnostics.push(diagnostic(
            definition,
            "lowering.transport",
            "E_FFI_IR_DECLARATION",
            "Native FFI lowering does not declare a transport.",
            "Declare `:transport :edn-buffer-v1`, `:transport :async-task-v1`, or `:transport :blocking-host-v1`.",
          ));
          false
        }
        Some("edn-buffer-v1" | "async-task-v1" | "blocking-host-v1") => true,
        Some(transport) => {
          diagnostics.push(diagnostic(
            definition,
            "lowering.transport",
            "E_FFI_IR_DECLARATION",
            format!("Native FFI transport `{transport}` is not supported."),
            "Use one of the published versioned native transports instead of an unversioned or Rust-layout ABI.",
          ));
          false
        }
      };

      if invoke_known && transport_known {
        let pair = (lowering.invoke.as_deref(), lowering.transport.as_deref());
        if !matches!(
          pair,
          (Some("sync"), Some("edn-buffer-v1"))
            | (Some("async"), Some("async-task-v1"))
            | (Some("blocking-callback"), Some("blocking-host-v1"))
        ) {
          diagnostics.push(diagnostic(
            definition,
            "lowering.transport",
            "E_FFI_IR_DECLARATION",
            format!(
              "Native FFI invocation mode `{}` is incompatible with transport `{}`.",
              lowering.invoke.as_deref().expect("known invocation mode"),
              lowering.transport.as_deref().expect("known transport")
            ),
            "Use sync + edn-buffer-v1, async + async-task-v1, or blocking-callback + blocking-host-v1.",
          ));
        }
      }
    }
    Some("js") => {
      if let Some(target) = lowering.target.as_deref()
        && !matches!(target, "browser" | "node")
      {
        diagnostics.push(diagnostic(
          definition,
          "lowering.target",
          "E_FFI_IR_DECLARATION",
          format!("JS FFI target `{target}` is not supported."),
          "Use `:target :browser`, `:target :node`, or omit the target for a shared JS boundary.",
        ));
      }
    }
    Some(backend) => diagnostics.push(diagnostic(
      definition,
      "lowering.backend",
      "E_FFI_IR_DECLARATION",
      format!("FFI backend `{backend}` is not part of Interface IR v{FFI_INTERFACE_IR_VERSION}."),
      "Use the native or JS backend, or keep the boundary behind a handwritten adapter until that backend has a versioned contract.",
    )),
  }
}

fn convert_lowering(metadata: &Edn, definition: &str) -> Result<(FfiLoweringIr, Vec<FfiInterfaceDiagnostic>), String> {
  let mut diagnostics = Vec::new();
  if !matches!(metadata, Edn::Struct(_) | Edn::Map(_)) {
    diagnostics.push(diagnostic(
      definition,
      "lowering",
      "E_FFI_IR_DECLARATION",
      "FFI lowering metadata must be a map or struct.",
      "Store backend lowering as `{} (:backend :native) (:symbol |name)` or the equivalent typed metadata struct.",
    ));
  }
  let backend = scalar_metadata(metadata, "backend", definition, &mut diagnostics);
  if backend.is_none() {
    diagnostics.push(diagnostic(
      definition,
      "lowering.backend",
      "E_FFI_IR_DECLARATION",
      "FFI lowering metadata does not declare a backend.",
      "Declare `:backend :native`, `:backend :js`, or another explicit backend before generation.",
    ));
  }
  let lowering = FfiLoweringIr {
    backend,
    target: scalar_metadata(metadata, "target", definition, &mut diagnostics),
    kind: scalar_metadata(metadata, "kind", definition, &mut diagnostics),
    symbol: scalar_metadata(metadata, "symbol", definition, &mut diagnostics),
    invoke: scalar_metadata(metadata, "invoke", definition, &mut diagnostics),
    transport: scalar_metadata(metadata, "transport", definition, &mut diagnostics),
    raw: canonical_edn_display(metadata),
  };
  validate_lowering_contract(definition, &lowering, &mut diagnostics);
  Ok((lowering, diagnostics))
}

pub fn export_snapshot(snapshot: &Snapshot, namespace: Option<&str>) -> Result<FfiExportReport, String> {
  let local_declarations = collect_local_type_declarations(snapshot);
  let mut candidates = snapshot
    .files
    .iter()
    .filter(|(ns, _)| namespace.is_none_or(|filter| ns.as_str() == filter))
    .flat_map(|(ns, file)| {
      file.defs.iter().filter_map(move |(name, entry)| {
        entry
          .ffi
          .as_ref()
          .filter(|ffi| is_ffi_boundary_candidate(ffi))
          .map(|ffi| (ns.as_str(), name.as_str(), entry, ffi))
      })
    })
    .collect::<Vec<_>>();
  candidates.sort_unstable_by(|left, right| (left.0, left.1).cmp(&(right.0, right.1)));

  let mut definitions = Vec::with_capacity(candidates.len());
  let mut interface_declarations = BTreeMap::new();
  let mut diagnostics = Vec::new();
  for (namespace, name, entry, metadata) in candidates {
    let id = format!("{namespace}/{name}");
    let definition_diagnostic_start = diagnostics.len();
    let mut required = BTreeSet::new();
    let mut signature = match convert_signature(entry, &id, namespace, &local_declarations, &mut required, false, true) {
      Ok(signature) => Some(signature),
      Err(errors) => {
        diagnostics.extend(errors);
        None
      }
    };
    if signature.is_some() {
      let (declarations, declaration_diagnostics) =
        convert_reachable_declarations(&id, &local_declarations, &mut required, true, false);
      if declaration_diagnostics.is_empty() {
        for declaration in declarations {
          interface_declarations.insert(declaration.id().to_owned(), declaration);
        }
      } else {
        diagnostics.extend(declaration_diagnostics);
        signature = None;
      }
    }
    let (lowering, lowering_diagnostics) = convert_lowering(metadata, &id)?;
    diagnostics.extend(lowering_diagnostics);
    let (status, diagnostic_codes) = finalize_definition_status(&diagnostics[definition_diagnostic_start..]);
    definitions.push(FfiDefinitionIr {
      id,
      namespace: namespace.to_owned(),
      name: name.to_owned(),
      doc: entry.doc.clone(),
      logical_schema: canonical_edn_display(&entry.schema.to_type_edn()),
      signature,
      lowering,
      status,
      diagnostic_codes,
    });
  }

  let supported = definitions
    .iter()
    .filter(|definition| definition.status == FfiDefinitionStatus::Supported)
    .count();
  let interface = FfiInterfaceDocument {
    version: FFI_INTERFACE_IR_VERSION,
    package: snapshot.package.clone(),
    package_version: snapshot.version.clone(),
    declarations: interface_declarations.into_values().collect(),
    definitions,
  };
  let summary = build_summary(interface.definitions.len(), supported, diagnostics.len());
  let revision = compute_revision(&interface, &diagnostics, "FFI Interface IR")?;
  Ok(FfiExportReport {
    revision,
    interface,
    summary,
    diagnostics,
  })
}

pub fn format_human_report(report: &FfiExportReport) -> String {
  let mut output = format_report_header(
    "Calcit FFI Interface IR",
    report.interface.version,
    &report.interface.package,
    &report.interface.package_version,
    &report.revision,
    report.interface.declarations.len(),
    &report.summary,
  );
  for definition in &report.interface.definitions {
    output.push_str(&format!(
      "- {} [{}] backend={} symbol={}\n",
      definition.id,
      definition.status.as_str(),
      definition.lowering.backend.as_deref().unwrap_or("<missing>"),
      definition.lowering.symbol.as_deref().unwrap_or("<none>"),
    ));
  }
  append_report_diagnostics(&mut output, &report.diagnostics);
  output
}
