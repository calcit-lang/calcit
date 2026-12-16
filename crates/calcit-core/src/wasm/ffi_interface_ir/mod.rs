mod component;
mod lowering;
mod types;

#[cfg(test)]
mod tests;

use md5::{Digest, Md5};
use serde::Serialize;

pub use component::{export_component_snapshot, format_component_human_report};
pub use lowering::{export_snapshot, format_human_report};

pub const FFI_INTERFACE_IR_VERSION: u32 = 4;
pub const FFI_INTERFACE_IR_SCHEMA_ID: &str = "https://calcit-lang.org/schemas/ffi-interface-ir-v4.schema.json";
pub const FFI_INTERFACE_IR_SCHEMA: &str = include_str!("../../../schemas/ffi-interface-ir-v4.schema.json");
pub const COMPONENT_INTERFACE_IR_VERSION: u32 = 4;
pub const COMPONENT_INTERFACE_IR_SCHEMA_ID: &str = "https://calcit-lang.org/schemas/component-interface-ir-v4.schema.json";
pub const COMPONENT_INTERFACE_IR_SCHEMA: &str = include_str!("../../../schemas/component-interface-ir-v4.schema.json");

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiInterfaceDocument {
  pub version: u32,
  pub package: String,
  pub package_version: String,
  pub declarations: Vec<FfiTypeDeclarationIr>,
  pub definitions: Vec<FfiDefinitionIr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FfiTypeDeclarationIr {
  Struct {
    id: String,
    namespace: String,
    name: String,
    type_parameters: Vec<String>,
    fields: Vec<FfiStructFieldIr>,
  },
  Enum {
    id: String,
    namespace: String,
    name: String,
    type_parameters: Vec<String>,
    variants: Vec<FfiEnumVariantIr>,
  },
  Union {
    id: String,
    namespace: String,
    name: String,
    members: Vec<FfiTypeIr>,
  },
}

impl FfiTypeDeclarationIr {
  fn id(&self) -> &str {
    match self {
      Self::Struct { id, .. } | Self::Enum { id, .. } | Self::Union { id, .. } => id,
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiStructFieldIr {
  pub name: String,
  #[serde(rename = "type")]
  pub type_ir: FfiTypeIr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiEnumVariantIr {
  pub name: String,
  pub payload: Vec<FfiTypeIr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiDefinitionIr {
  pub id: String,
  pub namespace: String,
  pub name: String,
  pub doc: String,
  pub logical_schema: String,
  pub signature: Option<FfiFunctionSignatureIr>,
  pub lowering: FfiLoweringIr,
  pub status: FfiDefinitionStatus,
  pub diagnostic_codes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FfiDefinitionStatus {
  Supported,
  Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiFunctionSignatureIr {
  pub parameters: Vec<FfiParameterIr>,
  pub result: FfiTypeIr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiParameterIr {
  pub position: usize,
  #[serde(rename = "type")]
  pub type_ir: FfiTypeIr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FfiTypeIr {
  Unit,
  Bool,
  Number,
  #[serde(rename = "int8")]
  Int8,
  #[serde(rename = "uint8")]
  UInt8,
  #[serde(rename = "int16")]
  Int16,
  #[serde(rename = "uint16")]
  UInt16,
  #[serde(rename = "int32")]
  Int32,
  #[serde(rename = "uint32")]
  UInt32,
  #[serde(rename = "int64")]
  Int64,
  #[serde(rename = "uint64")]
  UInt64,
  #[serde(rename = "float32")]
  Float32,
  #[serde(rename = "float64")]
  Float64,
  Char,
  String,
  Buffer,
  FfiResource,
  ReadableByteStream,
  List {
    item: Box<FfiTypeIr>,
  },
  Tuple {
    items: Vec<FfiTypeIr>,
  },
  Option {
    item: Box<FfiTypeIr>,
  },
  Result {
    ok: Box<FfiTypeIr>,
    error: Box<FfiTypeIr>,
  },
  Struct {
    id: String,
    arguments: Vec<FfiTypeIr>,
  },
  Enum {
    id: String,
    arguments: Vec<FfiTypeIr>,
  },
  Union {
    id: String,
  },
  TypeParameter {
    name: String,
  },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiLoweringIr {
  pub backend: Option<String>,
  pub target: Option<String>,
  pub kind: Option<String>,
  pub symbol: Option<String>,
  pub invoke: Option<String>,
  pub transport: Option<String>,
  pub raw: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiInterfaceDiagnostic {
  pub code: String,
  pub phase: String,
  pub severity: String,
  pub definition: String,
  pub path: String,
  pub message: String,
  pub suggestion: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiExportSummary {
  pub definitions: usize,
  pub supported: usize,
  pub unsupported: usize,
  pub diagnostics: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FfiExportReport {
  pub revision: String,
  pub interface: FfiInterfaceDocument,
  pub summary: FfiExportSummary,
  pub diagnostics: Vec<FfiInterfaceDiagnostic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ComponentDirection {
  Import,
  Export,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ComponentInvocation {
  Sync,
  Async,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentDefinitionIr {
  pub id: String,
  pub namespace: String,
  pub name: String,
  pub doc: String,
  pub logical_schema: String,
  pub direction: ComponentDirection,
  pub invocation: ComponentInvocation,
  pub module: Option<String>,
  pub symbol: String,
  pub signature: Option<FfiFunctionSignatureIr>,
  pub status: FfiDefinitionStatus,
  pub diagnostic_codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentInterfaceDocument {
  pub version: u32,
  pub package: String,
  pub package_version: String,
  pub declarations: Vec<FfiTypeDeclarationIr>,
  pub definitions: Vec<ComponentDefinitionIr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentExportReport {
  pub revision: String,
  pub interface: ComponentInterfaceDocument,
  pub summary: FfiExportSummary,
  pub diagnostics: Vec<FfiInterfaceDiagnostic>,
}

impl FfiDefinitionStatus {
  fn as_str(self) -> &'static str {
    match self {
      Self::Supported => "supported",
      Self::Unsupported => "unsupported",
    }
  }
}

fn diagnostic(
  definition: &str,
  path: impl Into<String>,
  code: &str,
  message: impl Into<String>,
  suggestion: &str,
) -> FfiInterfaceDiagnostic {
  FfiInterfaceDiagnostic {
    code: code.to_owned(),
    phase: "ffi-interface-ir".to_owned(),
    severity: "error".to_owned(),
    definition: definition.to_owned(),
    path: path.into(),
    message: message.into(),
    suggestion: suggestion.to_owned(),
  }
}

fn component_diagnostic(
  definition: &str,
  path: impl Into<String>,
  code: &str,
  message: impl Into<String>,
  suggestion: &str,
) -> FfiInterfaceDiagnostic {
  let mut item = diagnostic(definition, path, code, message, suggestion);
  "component-interface-ir".clone_into(&mut item.phase);
  item
}

fn componentize_diagnostic(mut item: FfiInterfaceDiagnostic) -> FfiInterfaceDiagnostic {
  let componentize_text = |text: String| {
    let native_name = format!("FFI Interface IR v{FFI_INTERFACE_IR_VERSION}");
    let component_name = format!("Component Interface IR v{COMPONENT_INTERFACE_IR_VERSION}");
    if text.contains(&native_name) {
      text.replace(&native_name, &component_name)
    } else {
      text.replace(&format!("Interface IR v{FFI_INTERFACE_IR_VERSION}"), &component_name)
    }
  };
  "component-interface-ir".clone_into(&mut item.phase);
  item.message = componentize_text(item.message);
  item.suggestion = componentize_text(item.suggestion);
  item
}

fn finalize_definition_status(diagnostics: &[FfiInterfaceDiagnostic]) -> (FfiDefinitionStatus, Vec<String>) {
  let mut diagnostic_codes = diagnostics.iter().map(|item| item.code.clone()).collect::<Vec<_>>();
  diagnostic_codes.sort_unstable();
  diagnostic_codes.dedup();
  let status = if diagnostic_codes.is_empty() {
    FfiDefinitionStatus::Supported
  } else {
    FfiDefinitionStatus::Unsupported
  };
  (status, diagnostic_codes)
}

fn build_summary(definitions_len: usize, supported: usize, diagnostics_len: usize) -> FfiExportSummary {
  FfiExportSummary {
    definitions: definitions_len,
    supported,
    unsupported: definitions_len - supported,
    diagnostics: diagnostics_len,
  }
}

fn compute_revision<T: Serialize>(interface: &T, diagnostics: &[FfiInterfaceDiagnostic], label: &str) -> Result<String, String> {
  let revision_payload =
    serde_json::to_vec(&(interface, diagnostics)).map_err(|error| format!("Failed to encode {label} revision input: {error}"))?;
  let mut hasher = Md5::new();
  hasher.update(revision_payload);
  Ok(format!("md5:{}", hex::encode(hasher.finalize())))
}

fn format_report_header(
  title: &str,
  version: u32,
  package: &str,
  package_version: &str,
  revision: &str,
  declarations_len: usize,
  summary: &FfiExportSummary,
) -> String {
  format!(
    "{title} v{version}\n- package: {package} {package_version}\n- revision: {revision}\n- declarations: {declarations_len}\n- definitions: {} ({} supported, {} unsupported)\n",
    summary.definitions, summary.supported, summary.unsupported,
  )
}

fn append_report_diagnostics(output: &mut String, diagnostics: &[FfiInterfaceDiagnostic]) {
  if !diagnostics.is_empty() {
    output.push_str("Diagnostics:\n");
    for item in diagnostics {
      output.push_str(&format!("- {} {} {}: {}\n", item.code, item.definition, item.path, item.message));
    }
  }
}
