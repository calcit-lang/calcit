use std::collections::{BTreeMap, BTreeSet, VecDeque};

use md5::{Digest, Md5};
use serde::Serialize;

use crate::calcit::{
  Calcit, CalcitEnumDef, CalcitNumericRefinement, CalcitStructDef, CalcitTypeAnnotation, CalcitUnionDef, SchemaKind,
};
use crate::data::cirru::code_to_calcit;
use crate::snapshot::{CodeEntry, Snapshot};
use cirru_edn::Edn;
use cirru_parser::Cirru;

pub const FFI_INTERFACE_IR_VERSION: u32 = 4;
pub const FFI_INTERFACE_IR_SCHEMA_ID: &str = "https://calcit-lang.org/schemas/ffi-interface-ir-v4.schema.json";
pub const FFI_INTERFACE_IR_SCHEMA: &str = include_str!("../../schemas/ffi-interface-ir-v4.schema.json");
pub const COMPONENT_INTERFACE_IR_VERSION: u32 = 4;
pub const COMPONENT_INTERFACE_IR_SCHEMA_ID: &str = "https://calcit-lang.org/schemas/component-interface-ir-v4.schema.json";
pub const COMPONENT_INTERFACE_IR_SCHEMA: &str = include_str!("../../schemas/component-interface-ir-v4.schema.json");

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

#[derive(Debug, Clone, PartialEq, Eq)]
struct ComponentBinding {
  direction: ComponentDirection,
  module: Option<String>,
  symbol: String,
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

#[derive(Debug, Clone)]
enum LocalTypeDeclaration {
  Struct {
    id: String,
    source_id: String,
    namespace: String,
    nominal: CalcitStructDef,
  },
  Enum {
    id: String,
    source_id: String,
    namespace: String,
    nominal: CalcitEnumDef,
  },
  /// A `defunion` declaration. Native FFI Interface IR v4 exports closed named
  /// unions directly; Component Interface IR v4 still reports them unsupported.
  Union {
    id: String,
    source_id: String,
    namespace: String,
    nominal: CalcitUnionDef,
  },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalTypeDeclarationKind {
  Struct,
  Enum,
  Union,
}

impl LocalTypeDeclaration {
  fn id(&self) -> &str {
    match self {
      Self::Struct { id, .. } | Self::Enum { id, .. } | Self::Union { id, .. } => id,
    }
  }

  fn namespace(&self) -> &str {
    match self {
      Self::Struct { namespace, .. } | Self::Enum { namespace, .. } | Self::Union { namespace, .. } => namespace,
    }
  }

  fn source_id(&self) -> &str {
    match self {
      Self::Struct { source_id, .. } | Self::Enum { source_id, .. } | Self::Union { source_id, .. } => source_id,
    }
  }

  fn kind(&self) -> LocalTypeDeclarationKind {
    match self {
      Self::Struct { .. } => LocalTypeDeclarationKind::Struct,
      Self::Enum { .. } => LocalTypeDeclarationKind::Enum,
      Self::Union { .. } => LocalTypeDeclarationKind::Union,
    }
  }

  fn type_parameters(&self) -> &[std::sync::Arc<str>] {
    match self {
      Self::Struct { nominal, .. } => nominal.generics.as_ref(),
      Self::Enum { nominal, .. } => nominal.generics(),
      Self::Union { .. } => &[],
    }
  }
}

type LocalTypeDeclarations = BTreeMap<String, Vec<LocalTypeDeclaration>>;

struct TypeConversionContext<'a> {
  declarations: &'a LocalTypeDeclarations,
  required: &'a mut BTreeSet<String>,
  current_namespace: &'a str,
  type_parameters: &'a BTreeSet<String>,
  allow_readable_byte_stream: bool,
  allow_native_extensions: bool,
}

fn normalized_type_name(name: &str) -> &str {
  name.trim_start_matches('\'')
}

fn explicit_builtin_type(name: &str) -> Option<&str> {
  match normalized_type_name(name) {
    "Option" | "calcit.core/Option" => Some("Option"),
    "Result" | "calcit.core/Result" => Some("Result"),
    "ReadableByteStream" | "calcit.core/ReadableByteStream" => Some("ReadableByteStream"),
    "StreamConsumeError" | "calcit.core/StreamConsumeError" => Some("StreamConsumeError"),
    _ => None,
  }
}

fn core_host_managed_type(name: &str) -> Option<&str> {
  match normalized_type_name(name) {
    "FfiTask" | "calcit.core/FfiTask" => Some("FfiTask"),
    "FfiResponse" | "calcit.core/FfiResponse" => Some("FfiResponse"),
    _ => None,
  }
}

fn convert_type_arguments(
  arguments: &[std::sync::Arc<CalcitTypeAnnotation>],
  definition: &str,
  path: &str,
  context: &mut TypeConversionContext<'_>,
) -> Result<Vec<FfiTypeIr>, Box<FfiInterfaceDiagnostic>> {
  arguments
    .iter()
    .enumerate()
    .map(|(index, argument)| convert_type(argument, definition, &format!("{path}.arguments.{index}"), context))
    .collect()
}

fn resolve_local_declaration<'a>(
  name: &str,
  expected_kind: Option<LocalTypeDeclarationKind>,
  definition: &str,
  path: &str,
  context: &'a TypeConversionContext<'_>,
) -> Result<&'a LocalTypeDeclaration, Box<FfiInterfaceDiagnostic>> {
  let name = normalized_type_name(name);
  let name_is_qualified = name.contains('/');
  let mut candidates = Vec::new();
  if name_is_qualified {
    if let Some(found) = context.declarations.get(name) {
      candidates.extend(found);
    }
  } else {
    let local_id = format!("{}/{name}", context.current_namespace);
    if let Some(found) = context.declarations.get(&local_id) {
      candidates.extend(found);
    }
  }
  if !context.allow_native_extensions {
    if expected_kind.is_none()
      && !candidates.is_empty()
      && candidates
        .iter()
        .all(|candidate| candidate.kind() == LocalTypeDeclarationKind::Union)
    {
      let id = candidates[0].id();
      return Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_UNSUPPORTED_TYPE",
        format!(
          "FFI Interface IR v{FFI_INTERFACE_IR_VERSION} cannot represent named union `{id}` at `{path}`; the declaration exists, but unions are not part of the IR yet."
        ),
        "Keep union-typed values behind a handwritten adapter: match the union in Calcit and pass a generator-safe member type or a declared local Struct/Enum across the generated binding.",
      )));
    }
    candidates.retain(|candidate| candidate.kind() != LocalTypeDeclarationKind::Union);
  }
  if let Some(kind) = expected_kind {
    candidates.retain(|candidate| candidate.kind() == kind);
  }
  candidates.sort_unstable_by_key(|candidate| candidate.source_id());

  match candidates.as_slice() {
    [declaration] => Ok(*declaration),
    [] => match core_host_managed_type(name) {
      Some(capability) => Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_HOST_MANAGED_TYPE",
        format!(
          "FFI Interface IR v{FFI_INTERFACE_IR_VERSION} deliberately does not represent host-managed core capability `{capability}` at `{path}`."
        ),
        "Keep this capability boundary handwritten: wrap opaque native task/response tokens with `ffi:task` or `ffi:response` inside the Calcit adapter, and do not expose their representation to generated bindings.",
      ))),
      None => Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_DECLARATION_MISSING",
        format!("FFI Interface IR v{FFI_INTERFACE_IR_VERSION} cannot resolve local type declaration `{name}` at `{path}`."),
        "Use a namespace-qualified local defstruct/defenum reference, or keep dependency/resource/host types behind a handwritten adapter until declarations can be included explicitly.",
      ))),
    },
    many => {
      let suggestion = if name_is_qualified {
        "Keep exactly one local defstruct/defenum source for this namespace-qualified nominal type."
      } else {
        "Use a namespace-qualified declaration ID; if it remains ambiguous, keep exactly one local defstruct/defenum source for that nominal type."
      };
      Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_DECLARATION_AMBIGUOUS",
        format!(
          "FFI Interface IR v{FFI_INTERFACE_IR_VERSION} found multiple local declarations for `{name}` at `{path}`: {}.",
          many.iter().map(|candidate| candidate.source_id()).collect::<Vec<_>>().join(", ")
        ),
        suggestion,
      )))
    }
  }
}

fn nominal_type(
  name: &str,
  expected_kind: Option<LocalTypeDeclarationKind>,
  arguments: &[std::sync::Arc<CalcitTypeAnnotation>],
  definition: &str,
  path: &str,
  context: &mut TypeConversionContext<'_>,
) -> Result<FfiTypeIr, Box<FfiInterfaceDiagnostic>> {
  if let Some(builtin) = explicit_builtin_type(name) {
    if builtin == "ReadableByteStream" {
      if !arguments.is_empty() {
        return Err(Box::new(diagnostic(
          definition,
          path,
          "E_FFI_IR_TYPE_ARGUMENT_ARITY",
          format!(
            "ReadableByteStream expects no type arguments at `{path}`, but received {}.",
            arguments.len()
          ),
          "Use ReadableByteStream without type arguments; the first supported stream item type is fixed to u8.",
        )));
      }
      if context.allow_readable_byte_stream {
        return Ok(FfiTypeIr::ReadableByteStream);
      }
      return Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_COMPONENT_ONLY_TYPE",
        "ReadableByteStream is only available at the Component boundary.",
        "Keep native and JavaScript FFI signatures on concrete Buffer values, or expose this definition through defwasm-export.",
      )));
    }
    if builtin == "StreamConsumeError" {
      if !arguments.is_empty() {
        return Err(Box::new(diagnostic(
          definition,
          path,
          "E_FFI_IR_TYPE_ARGUMENT_ARITY",
          format!(
            "StreamConsumeError expects no type arguments at `{path}`, but received {}.",
            arguments.len()
          ),
          "Use StreamConsumeError without type arguments.",
        )));
      }
      let id = "calcit.core/StreamConsumeError".to_owned();
      context.required.insert(id.clone());
      return Ok(FfiTypeIr::Enum { id, arguments: vec![] });
    }
    let converted = convert_type_arguments(arguments, definition, path, context)?;
    return match (builtin, converted.as_slice()) {
      ("Option", [item]) => Ok(FfiTypeIr::Option {
        item: Box::new(item.clone()),
      }),
      ("Result", [ok, error]) => Ok(FfiTypeIr::Result {
        ok: Box::new(ok.clone()),
        error: Box::new(error.clone()),
      }),
      ("Option", _) => Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_TYPE_ARGUMENT_ARITY",
        format!("Option expects 1 type argument at `{path}`, but received {}.", converted.len()),
        "Use Option<T> with exactly one generator-safe item type.",
      ))),
      ("Result", _) => Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_TYPE_ARGUMENT_ARITY",
        format!("Result expects 2 type arguments at `{path}`, but received {}.", converted.len()),
        "Use Result<T, E> with exactly one success type and one error type.",
      ))),
      _ => unreachable!("explicit_builtin_type returns a known built-in"),
    };
  }

  let declaration = resolve_local_declaration(name, expected_kind, definition, path, context)?;
  let expected_arity = declaration.type_parameters().len();
  if arguments.len() != expected_arity {
    return Err(Box::new(diagnostic(
      definition,
      path,
      "E_FFI_IR_TYPE_ARGUMENT_ARITY",
      format!(
        "Type declaration `{}` expects {expected_arity} argument(s) at `{path}`, but received {}.",
        declaration.id(),
        arguments.len()
      ),
      &format!(
        "Apply every declared type parameter exactly once; callable signatures remain monomorphic in Interface IR v{FFI_INTERFACE_IR_VERSION}."
      ),
    )));
  }
  let id = declaration.id().to_owned();
  let kind = declaration.kind();
  let converted = convert_type_arguments(arguments, definition, path, context)?;
  context.required.insert(id.clone());
  Ok(match kind {
    LocalTypeDeclarationKind::Struct => FfiTypeIr::Struct { id, arguments: converted },
    LocalTypeDeclarationKind::Enum => FfiTypeIr::Enum { id, arguments: converted },
    LocalTypeDeclarationKind::Union => FfiTypeIr::Union { id },
  })
}

fn convert_type(
  annotation: &CalcitTypeAnnotation,
  definition: &str,
  path: &str,
  context: &mut TypeConversionContext<'_>,
) -> Result<FfiTypeIr, Box<FfiInterfaceDiagnostic>> {
  match annotation {
    CalcitTypeAnnotation::Unit => Ok(FfiTypeIr::Unit),
    CalcitTypeAnnotation::Bool => Ok(FfiTypeIr::Bool),
    CalcitTypeAnnotation::Number => Ok(FfiTypeIr::Number),
    CalcitTypeAnnotation::Numeric(kind) => Ok(match kind {
      CalcitNumericRefinement::Int8 => FfiTypeIr::Int8,
      CalcitNumericRefinement::UInt8 => FfiTypeIr::UInt8,
      CalcitNumericRefinement::Int16 => FfiTypeIr::Int16,
      CalcitNumericRefinement::UInt16 => FfiTypeIr::UInt16,
      CalcitNumericRefinement::Int32 => FfiTypeIr::Int32,
      CalcitNumericRefinement::UInt32 => FfiTypeIr::UInt32,
      CalcitNumericRefinement::Int64 => FfiTypeIr::Int64,
      CalcitNumericRefinement::UInt64 => FfiTypeIr::UInt64,
      CalcitNumericRefinement::Float32 => FfiTypeIr::Float32,
      CalcitNumericRefinement::Float64 => FfiTypeIr::Float64,
      CalcitNumericRefinement::Char => FfiTypeIr::Char,
    }),
    CalcitTypeAnnotation::String => Ok(FfiTypeIr::String),
    CalcitTypeAnnotation::Buffer => Ok(FfiTypeIr::Buffer),
    CalcitTypeAnnotation::FfiResource => {
      if context.allow_native_extensions {
        Ok(FfiTypeIr::FfiResource)
      } else {
        Err(Box::new(diagnostic(
          definition,
          path,
          "E_FFI_IR_UNSUPPORTED_TYPE",
          format!("FFI Interface IR v{FFI_INTERFACE_IR_VERSION} cannot represent native FfiResource at `{path}` on this boundary."),
          "Native FfiResource is tied to the native resource-v1 dylib protocol; keep Component boundaries on value types or wait for WIT resource lowering.",
        )))
      }
    }
    CalcitTypeAnnotation::List(item) => Ok(FfiTypeIr::List {
      item: Box::new(convert_type(item, definition, &format!("{path}.item"), context)?),
    }),
    CalcitTypeAnnotation::Tuple(items) => {
      if items.is_empty() {
        return Err(Box::new(diagnostic(
          definition,
          path,
          "E_FFI_IR_EMPTY_TUPLE",
          format!("FFI Interface IR v{FFI_INTERFACE_IR_VERSION} cannot represent an empty Tuple at `{path}`."),
          "Provide at least one element type for Tuple, or use Unit for an empty result.",
        )));
      }
      let converted = items
        .iter()
        .enumerate()
        .map(|(index, item)| convert_type(item, definition, &format!("{path}.items[{index}]"), context))
        .collect::<Result<Vec<_>, _>>()?;
      Ok(FfiTypeIr::Tuple { items: converted })
    }
    CalcitTypeAnnotation::TypeRef(name, arguments) => nominal_type(name, None, arguments, definition, path, context),
    CalcitTypeAnnotation::Struct(struct_def, arguments) => nominal_type(
      struct_def.name.ref_str(),
      Some(LocalTypeDeclarationKind::Struct),
      arguments,
      definition,
      path,
      context,
    ),
    CalcitTypeAnnotation::Enum(enum_def, arguments) => nominal_type(
      enum_def.name().ref_str(),
      Some(LocalTypeDeclarationKind::Enum),
      arguments,
      definition,
      path,
      context,
    ),
    CalcitTypeAnnotation::StructValue(struct_def) => nominal_type(
      struct_def.name.ref_str(),
      Some(LocalTypeDeclarationKind::Struct),
      &[],
      definition,
      path,
      context,
    ),
    CalcitTypeAnnotation::EnumValue(enum_def) => nominal_type(
      enum_def.name().ref_str(),
      Some(LocalTypeDeclarationKind::Enum),
      &[],
      definition,
      path,
      context,
    ),
    CalcitTypeAnnotation::TypeVar(name) if context.type_parameters.contains(name.as_ref()) => Ok(FfiTypeIr::TypeParameter {
      name: name.trim_start_matches('\'').to_owned(),
    }),
    CalcitTypeAnnotation::Dynamic => Err(Box::new(diagnostic(
      definition,
      path,
      "E_FFI_IR_DYNAMIC_TYPE",
      format!("FFI Interface IR v{FFI_INTERFACE_IR_VERSION} cannot generate an open Dynamic type at `{path}`."),
      "Replace Dynamic at the raw binding with a concrete generator-safe type or a declared local Struct/Enum. If the payload is intentionally open, keep it behind a handwritten adapter and validate or decode it before entering typed business code.",
    ))),
    CalcitTypeAnnotation::Fn(signature) if signature.fn_kind == SchemaKind::Macro => Err(Box::new(diagnostic(
      definition,
      path,
      "E_FFI_IR_UNSUPPORTED_TYPE",
      format!("FFI Interface IR v{FFI_INTERFACE_IR_VERSION} cannot represent a macro schema at `{path}`."),
      "Keep macros outside runtime FFI signatures. Expose a runtime Fn only when it is an actual callback boundary, or move compile-time orchestration into handwritten Calcit code.",
    ))),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => Err(Box::new(diagnostic(
      definition,
      path,
      "E_FFI_IR_CALLBACK_TYPE",
      format!(
        "FFI Interface IR v{FFI_INTERFACE_IR_VERSION} does not model callback type `{}` at `{path}`.",
        annotation.to_brief_string()
      ),
      "Keep callback ownership, thread affinity, and lifetime orchestration in a handwritten adapter. Expose only generator-safe request and result values across generated raw bindings.",
    ))),
    unsupported => Err(Box::new(diagnostic(
      definition,
      path,
      "E_FFI_IR_UNSUPPORTED_TYPE",
      format!(
        "FFI Interface IR v{FFI_INTERFACE_IR_VERSION} cannot represent Calcit type `{}` at `{path}`.",
        unsupported.to_brief_string()
      ),
      "Use Unit, Bool, Number, String, Buffer, List, Option, Result, or an explicitly declared local Struct/Enum; keep Map/Set, Ref, resources, host objects, and other non-portable values behind a handwritten adapter.",
    ))),
  }
}

fn convert_signature(
  entry: &CodeEntry,
  definition: &str,
  namespace: &str,
  declarations: &LocalTypeDeclarations,
  required: &mut BTreeSet<String>,
  allow_readable_byte_stream: bool,
  allow_native_extensions: bool,
) -> Result<FfiFunctionSignatureIr, Vec<FfiInterfaceDiagnostic>> {
  let CalcitTypeAnnotation::Fn(signature) = entry.schema.as_ref() else {
    return Err(vec![diagnostic(
      definition,
      "logical_schema",
      "E_FFI_IR_UNSUPPORTED_SCHEMA",
      format!(
        "FFI Interface IR v{FFI_INTERFACE_IR_VERSION} currently exports function schemas, but `{definition}` has `{}`.",
        entry.schema.to_brief_string()
      ),
      "Expose a typed function at the raw binding boundary; keep macros, traits, and data declarations outside the generated callable inventory.",
    )]);
  };

  let mut diagnostics = Vec::new();
  if signature.fn_kind != SchemaKind::Fn {
    diagnostics.push(diagnostic(
      definition,
      "logical_schema.kind",
      "E_FFI_IR_UNSUPPORTED_SCHEMA",
      "Macro-kind function schemas cannot be exported as runtime FFI calls.",
      "Use a runtime Fn schema for the raw FFI binding.",
    ));
  }
  if !signature.generics.is_empty() || !signature.where_bounds.is_empty() {
    diagnostics.push(diagnostic(
      definition,
      "logical_schema.generics",
      "E_FFI_IR_UNSUPPORTED_GENERIC",
      format!("Generic and trait-bounded FFI call signatures are not part of Interface IR v{FFI_INTERFACE_IR_VERSION}."),
      "Expose a monomorphic raw binding and keep generic normalization in handwritten Calcit code.",
    ));
  }
  if signature.rest_type.is_some() {
    diagnostics.push(diagnostic(
      definition,
      "logical_schema.rest",
      "E_FFI_IR_UNSUPPORTED_REST",
      format!("Variadic FFI call signatures are not part of Interface IR v{FFI_INTERFACE_IR_VERSION}."),
      "Expose a fixed-arity raw binding, using a typed List or Tuple when the host needs multiple values.",
    ));
  }

  let type_parameters = BTreeSet::new();
  let mut context = TypeConversionContext {
    declarations,
    required,
    current_namespace: namespace,
    type_parameters: &type_parameters,
    allow_readable_byte_stream,
    allow_native_extensions,
  };
  let mut parameters = Vec::with_capacity(signature.arg_types.len());
  for (position, annotation) in signature.arg_types.iter().enumerate() {
    match convert_type(
      annotation,
      definition,
      &format!("signature.parameters.{position}.type"),
      &mut context,
    ) {
      Ok(type_ir) => parameters.push(FfiParameterIr { position, type_ir }),
      Err(error) => diagnostics.push(*error),
    }
  }
  let result = match convert_type(&signature.return_type, definition, "signature.result", &mut context) {
    Ok(result) => Some(result),
    Err(error) => {
      diagnostics.push(*error);
      None
    }
  };

  if diagnostics.is_empty() {
    Ok(FfiFunctionSignatureIr {
      parameters,
      result: result.expect("successful signature conversion has a result"),
    })
  } else {
    Err(diagnostics)
  }
}

fn cirru_may_define_nominal_type(code: &Cirru) -> bool {
  let Cirru::List(items) = code else {
    return false;
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return false;
  };
  match head.rsplit('/').next().unwrap_or(head) {
    "defstruct" | "defenum" | "defunion" | "&struct-def:new" | "&enum-def:new" | "&union-def:new" => true,
    "def" => items.get(2).is_some_and(cirru_may_define_nominal_type),
    "impl-traits" => items.get(1).is_some_and(cirru_may_define_nominal_type),
    "quote" => items.get(1).is_some_and(cirru_may_define_nominal_type),
    _ => false,
  }
}

fn local_nominal_id(namespace: &str, name: &str) -> String {
  let name = normalized_type_name(name);
  if name.contains('/') {
    name.to_owned()
  } else {
    format!("{namespace}/{name}")
  }
}

fn collect_local_type_declarations(snapshot: &Snapshot) -> LocalTypeDeclarations {
  let mut declarations = BTreeMap::new();
  for (namespace, file) in &snapshot.files {
    for (definition, entry) in &file.defs {
      if !cirru_may_define_nominal_type(&entry.code) {
        continue;
      }
      let Ok(code) = code_to_calcit(&entry.code, namespace, definition, vec![]) else {
        continue;
      };
      let Some(declaration) = crate::calcit::type_annotation::resolve_type_def_from_code(&code) else {
        continue;
      };
      let source_id = format!("{namespace}/{definition}");
      let source = match declaration {
        Calcit::StructDef(nominal) => {
          let id = local_nominal_id(namespace, nominal.name.ref_str());
          LocalTypeDeclaration::Struct {
            id,
            source_id,
            namespace: namespace.clone(),
            nominal: nominal.as_ref().clone(),
          }
        }
        Calcit::EnumDef(nominal) => {
          let id = local_nominal_id(namespace, nominal.name().ref_str());
          LocalTypeDeclaration::Enum {
            id,
            source_id,
            namespace: namespace.clone(),
            nominal: nominal.as_ref().clone(),
          }
        }
        Calcit::UnionDef(nominal) => {
          let id = local_nominal_id(namespace, nominal.name.ref_str());
          LocalTypeDeclaration::Union {
            id,
            source_id,
            namespace: namespace.clone(),
            nominal: nominal.as_ref().clone(),
          }
        }
        _ => continue,
      };
      declarations.entry(source.id().to_owned()).or_insert_with(Vec::new).push(source);
    }
  }
  for candidates in declarations.values_mut() {
    candidates.sort_unstable_by(|left, right| left.source_id().cmp(right.source_id()));
  }
  declarations
}

fn declaration_type_parameters(source: &LocalTypeDeclaration) -> Vec<String> {
  source
    .type_parameters()
    .iter()
    .map(|parameter| parameter.trim_start_matches('\'').to_owned())
    .collect()
}

fn convert_declaration(
  source: &LocalTypeDeclaration,
  owner_definition: &str,
  declarations: &LocalTypeDeclarations,
  required: &mut BTreeSet<String>,
  allow_native_extensions: bool,
  use_declaration_order: bool,
) -> Result<FfiTypeDeclarationIr, Vec<FfiInterfaceDiagnostic>> {
  let mut diagnostics = Vec::new();
  let parameters = declaration_type_parameters(source);
  let type_parameters = parameters.iter().cloned().collect::<BTreeSet<_>>();
  let mut context = TypeConversionContext {
    declarations,
    required,
    current_namespace: source.namespace(),
    type_parameters: &type_parameters,
    allow_readable_byte_stream: false,
    allow_native_extensions,
  };

  match source {
    LocalTypeDeclaration::Struct {
      id, namespace, nominal, ..
    } => {
      if !nominal.where_bounds.is_empty() {
        diagnostics.push(diagnostic(
          owner_definition,
          format!("declarations.{id}.type_parameters"),
          "E_FFI_IR_DECLARATION_BOUNDS",
          format!(
            "Struct declaration `{id}` has trait-bounded type parameters, which Interface IR v{FFI_INTERFACE_IR_VERSION} cannot lower portably."
          ),
          "Expose an unbounded transport struct or keep trait-constrained normalization in handwritten Calcit code.",
        ));
      }
      let ordered_fields: Vec<(&cirru_edn::EdnTag, &std::sync::Arc<CalcitTypeAnnotation>)> = if use_declaration_order {
        nominal
          .declaration_fields()
          .iter()
          .filter_map(|name| {
            nominal
              .index_of(name.ref_str())
              .and_then(|idx| nominal.field_types.get(idx).map(|annotation| (name, annotation)))
          })
          .collect()
      } else {
        nominal.fields.iter().zip(nominal.field_types.iter()).collect()
      };
      let mut fields = Vec::with_capacity(ordered_fields.len());
      for (index, (name, annotation)) in ordered_fields.into_iter().enumerate() {
        match convert_type(
          annotation,
          owner_definition,
          &format!("declarations.{id}.fields.{index}.type"),
          &mut context,
        ) {
          Ok(type_ir) => fields.push(FfiStructFieldIr {
            name: name.ref_str().to_owned(),
            type_ir,
          }),
          Err(error) => diagnostics.push(*error),
        }
      }
      if diagnostics.is_empty() {
        Ok(FfiTypeDeclarationIr::Struct {
          id: id.clone(),
          namespace: namespace.clone(),
          name: nominal.name.ref_str().to_owned(),
          type_parameters: parameters,
          fields,
        })
      } else {
        Err(diagnostics)
      }
    }
    LocalTypeDeclaration::Enum {
      id, namespace, nominal, ..
    } => {
      if !nominal.where_bounds().is_empty() {
        diagnostics.push(diagnostic(
          owner_definition,
          format!("declarations.{id}.type_parameters"),
          "E_FFI_IR_DECLARATION_BOUNDS",
          format!(
            "Enum declaration `{id}` has trait-bounded type parameters, which Interface IR v{FFI_INTERFACE_IR_VERSION} cannot lower portably."
          ),
          "Expose an unbounded transport enum or keep trait-constrained normalization in handwritten Calcit code.",
        ));
      }
      let ordered_variants = if use_declaration_order {
        nominal.variants_in_declaration_order()
      } else {
        nominal.variants().iter().collect()
      };
      let mut variants = Vec::with_capacity(ordered_variants.len());
      for (variant_index, variant) in ordered_variants.into_iter().enumerate() {
        let mut payload = Vec::with_capacity(variant.payload_types().len());
        for (payload_index, annotation) in variant.payload_types().iter().enumerate() {
          match convert_type(
            annotation,
            owner_definition,
            &format!("declarations.{id}.variants.{variant_index}.payload.{payload_index}"),
            &mut context,
          ) {
            Ok(type_ir) => payload.push(type_ir),
            Err(error) => diagnostics.push(*error),
          }
        }
        variants.push(FfiEnumVariantIr {
          name: variant.tag.ref_str().to_owned(),
          payload,
        });
      }
      if diagnostics.is_empty() {
        Ok(FfiTypeDeclarationIr::Enum {
          id: id.clone(),
          namespace: namespace.clone(),
          name: nominal.name().ref_str().to_owned(),
          type_parameters: parameters,
          variants,
        })
      } else {
        Err(diagnostics)
      }
    }
    LocalTypeDeclaration::Union {
      id, namespace, nominal, ..
    } => {
      if !allow_native_extensions {
        return Err(vec![diagnostic(
          owner_definition,
          format!("declarations.{id}"),
          "E_FFI_IR_UNSUPPORTED_TYPE",
          format!("FFI Interface IR v{FFI_INTERFACE_IR_VERSION} cannot represent named union `{id}`."),
          "Keep union-typed values behind a handwritten adapter.",
        )]);
      }
      let parsed_members = nominal.members();
      if parsed_members.len() < 2 {
        diagnostics.push(diagnostic(
          owner_definition,
          format!("declarations.{id}.members"),
          "E_FFI_IR_UNSUPPORTED_TYPE",
          format!(
            "Named union `{id}` must declare at least 2 members to export in FFI Interface IR v{FFI_INTERFACE_IR_VERSION}, got {}.",
            parsed_members.len()
          ),
          "Declare at least two distinct member types in `defunion`, or use the single type directly.",
        ));
      }
      let mut members = Vec::with_capacity(parsed_members.len());
      for (index, annotation) in parsed_members.iter().enumerate() {
        match convert_type(
          annotation,
          owner_definition,
          &format!("declarations.{id}.members.{index}"),
          &mut context,
        ) {
          Ok(type_ir) => {
            if members.contains(&type_ir) {
              diagnostics.push(diagnostic(
                owner_definition,
                format!("declarations.{id}.members.{index}"),
                "E_FFI_IR_UNSUPPORTED_TYPE",
                format!("Named union `{id}` repeats an identical member type at index {index}."),
                "Keep every member of a `defunion` distinct.",
              ));
            } else {
              members.push(type_ir);
            }
          }
          Err(error) => diagnostics.push(*error),
        }
      }
      if diagnostics.is_empty() {
        Ok(FfiTypeDeclarationIr::Union {
          id: id.clone(),
          namespace: namespace.clone(),
          name: nominal.name.ref_str().to_owned(),
          members,
        })
      } else {
        Err(diagnostics)
      }
    }
  }
}

fn convert_reachable_declarations(
  owner_definition: &str,
  declarations: &LocalTypeDeclarations,
  required: &mut BTreeSet<String>,
  allow_native_extensions: bool,
  use_declaration_order: bool,
) -> (Vec<FfiTypeDeclarationIr>, Vec<FfiInterfaceDiagnostic>) {
  let mut pending = required.iter().cloned().collect::<VecDeque<_>>();
  let mut visited = BTreeSet::new();
  let mut converted = BTreeMap::new();
  let mut diagnostics = Vec::new();

  while let Some(id) = pending.pop_front() {
    if !visited.insert(id.clone()) {
      continue;
    }
    let Some(candidates) = declarations.get(&id) else {
      if id == "calcit.core/StreamConsumeError" {
        converted.insert(
          id.clone(),
          FfiTypeDeclarationIr::Enum {
            id,
            namespace: "calcit.core".into(),
            name: "StreamConsumeError".into(),
            type_parameters: vec![],
            variants: vec![FfiEnumVariantIr {
              name: "total-limit".into(),
              payload: vec![],
            }],
          },
        );
        continue;
      }
      diagnostics.push(diagnostic(
        owner_definition,
        format!("declarations.{id}"),
        "E_FFI_IR_DECLARATION_MISSING",
        format!("Required declaration `{id}` disappeared while building Interface IR v{FFI_INTERFACE_IR_VERSION}."),
        "Keep the namespace-qualified local declaration in the same snapshot as its FFI signature.",
      ));
      continue;
    };
    let [source] = candidates.as_slice() else {
      diagnostics.push(diagnostic(
        owner_definition,
        format!("declarations.{id}"),
        "E_FFI_IR_DECLARATION_AMBIGUOUS",
        format!(
          "Required declaration `{id}` resolves to multiple snapshot definitions: {}.",
          candidates
            .iter()
            .map(LocalTypeDeclaration::source_id)
            .collect::<Vec<_>>()
            .join(", ")
        ),
        "Keep one local defstruct/defenum source for each namespace-qualified nominal type.",
      ));
      continue;
    };
    match convert_declaration(
      source,
      owner_definition,
      declarations,
      required,
      allow_native_extensions,
      use_declaration_order,
    ) {
      Ok(declaration) => {
        converted.insert(declaration.id().to_owned(), declaration);
      }
      Err(errors) => diagnostics.extend(errors),
    }
    for nested in required.iter() {
      if !visited.contains(nested) && !pending.contains(nested) {
        pending.push_back(nested.clone());
      }
    }
  }

  (converted.into_values().collect(), diagnostics)
}

fn metadata_value<'a>(metadata: &'a Edn, key: &str) -> Option<&'a Edn> {
  match metadata {
    Edn::Struct(value) => value.pairs.iter().find(|(field, _)| field.ref_str() == key).map(|(_, value)| value),
    Edn::Map(value) => value.get(&Edn::tag(key)),
    _ => None,
  }
}

fn canonical_edn_display(value: &Edn) -> String {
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
    Some(Edn::Tag(value)) => value.ref_str() == "external-object",
    Some(Edn::Str(value) | Edn::Symbol(value)) => value.trim_start_matches(':') == "external-object",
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
        "E_FFI_IR_METADATA_TYPE",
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
          "E_FFI_IR_TARGET_INVALID",
          format!("Native FFI lowering cannot target `{target}`."),
          "Omit `:target` for the current native host or use `:target :native`; browser/node targets belong to the JS backend.",
        ));
      }

      match lowering.symbol.as_deref() {
        None => diagnostics.push(diagnostic(
          definition,
          "lowering.symbol",
          "E_FFI_IR_SYMBOL_REQUIRED",
          "Native FFI lowering does not declare a base symbol.",
          "Declare a portable C identifier such as `:symbol |read_file`; Calcit derives the versioned protocol suffix.",
        )),
        Some(symbol) if !is_portable_c_identifier(symbol) => diagnostics.push(diagnostic(
          definition,
          "lowering.symbol",
          "E_FFI_IR_SYMBOL_INVALID",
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
            "E_FFI_IR_INVOKE_REQUIRED",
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
            "E_FFI_IR_INVOKE_UNKNOWN",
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
            "E_FFI_IR_TRANSPORT_REQUIRED",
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
            "E_FFI_IR_TRANSPORT_UNKNOWN",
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
            "E_FFI_IR_TRANSPORT_MISMATCH",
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
          "E_FFI_IR_TARGET_INVALID",
          format!("JS FFI target `{target}` is not supported."),
          "Use `:target :browser`, `:target :node`, or omit the target for a shared JS boundary.",
        ));
      }
    }
    Some(backend) => diagnostics.push(diagnostic(
      definition,
      "lowering.backend",
      "E_FFI_IR_BACKEND_UNKNOWN",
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
      "E_FFI_IR_METADATA_SHAPE",
      "FFI lowering metadata must be a map or struct.",
      "Store backend lowering as `{} (:backend :native) (:symbol |name)` or the equivalent typed metadata struct.",
    ));
  }
  let backend = scalar_metadata(metadata, "backend", definition, &mut diagnostics);
  if backend.is_none() {
    diagnostics.push(diagnostic(
      definition,
      "lowering.backend",
      "E_FFI_IR_BACKEND_REQUIRED",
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
    let definition_diagnostics = &diagnostics[definition_diagnostic_start..];
    let mut diagnostic_codes = definition_diagnostics.iter().map(|item| item.code.clone()).collect::<Vec<_>>();
    diagnostic_codes.sort_unstable();
    diagnostic_codes.dedup();
    let status = if diagnostic_codes.is_empty() {
      FfiDefinitionStatus::Supported
    } else {
      FfiDefinitionStatus::Unsupported
    };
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
  let summary = FfiExportSummary {
    definitions: interface.definitions.len(),
    supported,
    unsupported: interface.definitions.len() - supported,
    diagnostics: diagnostics.len(),
  };
  let revision_payload = serde_json::to_vec(&(&interface, &diagnostics))
    .map_err(|error| format!("Failed to encode FFI Interface IR revision input: {error}"))?;
  let mut hasher = Md5::new();
  hasher.update(revision_payload);
  let revision = format!("md5:{}", hex::encode(hasher.finalize()));
  Ok(FfiExportReport {
    revision,
    interface,
    summary,
    diagnostics,
  })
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
            "E_COMPONENT_IR_INVALID_EXPORT",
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
          "E_COMPONENT_IR_INVALID_IMPORT",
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
      "E_COMPONENT_IR_STREAM_DIRECTION",
      "ReadableByteStream is initially supported only as a Component export parameter.",
      "Move stream production and imported stream functions behind a handwritten host adapter; keep this binding as an async defwasm-export consumer.",
    ));
  }
  if invocation != ComponentInvocation::Async {
    diagnostics.push(component_diagnostic(
      definition,
      "logical_schema.invocation",
      "E_COMPONENT_IR_STREAM_REQUIRES_ASYNC",
      "ReadableByteStream requires an async Component export so blocked reads and cancellation remain below the Calcit surface.",
      "Mark the function schema with :async true.",
    ));
  }
  for parameter in stream_parameters {
    if parameter.type_ir != FfiTypeIr::ReadableByteStream {
      diagnostics.push(component_diagnostic(
        definition,
        format!("signature.parameters.{}.type", parameter.position),
        "E_COMPONENT_IR_STREAM_NESTED",
        "ReadableByteStream must be a direct parameter; nested stream ownership is not supported.",
        "Use one direct ReadableByteStream parameter. General Stream<T>, optional streams, collections of streams, and nominal nesting remain unsupported.",
      ));
    }
  }
  if type_contains_readable_byte_stream(&signature.result) {
    diagnostics.push(component_diagnostic(
      definition,
      "signature.result",
      "E_COMPONENT_IR_STREAM_ESCAPE",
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
        "E_COMPONENT_IR_UNSUPPORTED_ARITY",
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
          "E_COMPONENT_IR_UNSUPPORTED_GENERIC",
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
    let definition_diagnostics = &diagnostics[definition_diagnostic_start..];
    let mut diagnostic_codes = definition_diagnostics.iter().map(|item| item.code.clone()).collect::<Vec<_>>();
    diagnostic_codes.sort_unstable();
    diagnostic_codes.dedup();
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
      status: if diagnostic_codes.is_empty() {
        FfiDefinitionStatus::Supported
      } else {
        FfiDefinitionStatus::Unsupported
      },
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
      let code = "E_COMPONENT_IR_SYMBOL_CONFLICT";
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
  let summary = FfiExportSummary {
    definitions: interface.definitions.len(),
    supported,
    unsupported: interface.definitions.len() - supported,
    diagnostics: diagnostics.len(),
  };
  let revision_payload = serde_json::to_vec(&(&interface, &diagnostics))
    .map_err(|error| format!("Failed to encode Component Interface IR revision input: {error}"))?;
  let mut hasher = Md5::new();
  hasher.update(revision_payload);
  Ok(ComponentExportReport {
    revision: format!("md5:{}", hex::encode(hasher.finalize())),
    interface,
    summary,
    diagnostics,
  })
}

pub fn format_component_human_report(report: &ComponentExportReport) -> String {
  let mut output = format!(
    "Calcit Component Interface IR v{}\n- package: {} {}\n- revision: {}\n- declarations: {}\n- definitions: {} ({} supported, {} unsupported)\n",
    report.interface.version,
    report.interface.package,
    report.interface.package_version,
    report.revision,
    report.interface.declarations.len(),
    report.summary.definitions,
    report.summary.supported,
    report.summary.unsupported,
  );
  for definition in &report.interface.definitions {
    output.push_str(&format!(
      "- {} [{}] direction={:?} invocation={} module={} symbol={}\n",
      definition.id,
      match definition.status {
        FfiDefinitionStatus::Supported => "supported",
        FfiDefinitionStatus::Unsupported => "unsupported",
      },
      definition.direction,
      match definition.invocation {
        ComponentInvocation::Sync => "sync",
        ComponentInvocation::Async => "async",
      },
      definition.module.as_deref().unwrap_or("<world>"),
      definition.symbol,
    ));
  }
  if !report.diagnostics.is_empty() {
    output.push_str("Diagnostics:\n");
    for item in &report.diagnostics {
      output.push_str(&format!("- {} {} {}: {}\n", item.code, item.definition, item.path, item.message));
    }
  }
  output
}

pub fn format_human_report(report: &FfiExportReport) -> String {
  let mut output = format!(
    "Calcit FFI Interface IR v{}\n- package: {} {}\n- revision: {}\n- declarations: {}\n- definitions: {} ({} supported, {} unsupported)\n",
    report.interface.version,
    report.interface.package,
    report.interface.package_version,
    report.revision,
    report.interface.declarations.len(),
    report.summary.definitions,
    report.summary.supported,
    report.summary.unsupported,
  );
  for definition in &report.interface.definitions {
    output.push_str(&format!(
      "- {} [{}] backend={} symbol={}\n",
      definition.id,
      match definition.status {
        FfiDefinitionStatus::Supported => "supported",
        FfiDefinitionStatus::Unsupported => "unsupported",
      },
      definition.lowering.backend.as_deref().unwrap_or("<missing>"),
      definition.lowering.symbol.as_deref().unwrap_or("<none>"),
    ));
  }
  if !report.diagnostics.is_empty() {
    output.push_str("Diagnostics:\n");
    for item in &report.diagnostics {
      output.push_str(&format!("- {} {} {}: {}\n", item.code, item.definition, item.path, item.message));
    }
  }
  output
}

#[cfg(test)]
mod tests {
  use std::collections::{HashMap, HashSet};
  use std::sync::Arc;

  use cirru_edn::Edn;
  use cirru_parser::Cirru;

  use super::*;
  use crate::calcit::{CalcitFnTypeAnnotation, DYNAMIC_TYPE};
  use crate::snapshot::{CodeEntry, FileInSnapShot, NsEntry};

  fn function_entry(args: Vec<Arc<CalcitTypeAnnotation>>, result: Arc<CalcitTypeAnnotation>, ffi: Edn) -> CodeEntry {
    CodeEntry {
      doc: "test binding".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: Cirru::List(vec![]),
      schema: Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: args,
        return_type: result,
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      }))),
      ffi: Some(ffi),
    }
  }

  fn component_function_entry(source: &str, args: Vec<Arc<CalcitTypeAnnotation>>, result: Arc<CalcitTypeAnnotation>) -> CodeEntry {
    let mut entry = function_entry(args, result, Edn::Nil);
    entry.ffi = None;
    entry.code = cirru_parser::parse(source)
      .expect("parse component boundary fixture")
      .into_iter()
      .next()
      .expect("one component boundary fixture");
    entry
  }

  fn async_component_function_entry(
    source: &str,
    args: Vec<Arc<CalcitTypeAnnotation>>,
    result: Arc<CalcitTypeAnnotation>,
  ) -> CodeEntry {
    let mut entry = component_function_entry(source, args, result);
    let CalcitTypeAnnotation::Fn(signature) = entry.schema.as_ref() else {
      unreachable!("component function fixture must carry a function schema")
    };
    entry.schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_async_invocation())));
    entry
  }

  fn data_entry(code: &str) -> CodeEntry {
    let parsed = cirru_parser::parse(code).expect("parse data declaration fixture");
    CodeEntry {
      doc: "test declaration".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: parsed.into_iter().next().expect("one data declaration fixture"),
      schema: DYNAMIC_TYPE.clone(),
      ffi: None,
    }
  }

  fn readable_byte_stream_type() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/ReadableByteStream"),
      Arc::new(vec![]),
    ))
  }

  #[test]
  fn component_ir_v4_scopes_readable_byte_stream_to_async_export_parameters() {
    let accepted = export_component_snapshot(
      &snapshot(vec![(
        "consume",
        async_component_function_entry(
          "defwasm-export consume (stream) &unit",
          vec![readable_byte_stream_type()],
          Arc::new(CalcitTypeAnnotation::Unit),
        ),
      )]),
      None,
    )
    .expect("export scoped byte stream contract");
    assert!(accepted.diagnostics.is_empty(), "stream diagnostics: {:?}", accepted.diagnostics);
    assert_eq!(accepted.interface.version, 4);
    assert_eq!(
      accepted.interface.definitions[0]
        .signature
        .as_ref()
        .expect("supported stream signature")
        .parameters[0]
        .type_ir,
      FfiTypeIr::ReadableByteStream
    );
    let encoded = serde_json::to_value(&accepted.interface).expect("serialize stream contract");
    assert_eq!(
      encoded["definitions"][0]["signature"]["parameters"][0]["type"]["kind"],
      "readable-byte-stream"
    );

    let sync = export_component_snapshot(
      &snapshot(vec![(
        "consume",
        component_function_entry(
          "defwasm-export consume (stream) &unit",
          vec![readable_byte_stream_type()],
          Arc::new(CalcitTypeAnnotation::Unit),
        ),
      )]),
      None,
    )
    .expect("reject synchronous stream consumer");
    assert!(
      sync
        .diagnostics
        .iter()
        .any(|item| item.code == "E_COMPONENT_IR_STREAM_REQUIRES_ASYNC")
    );

    let imported = export_component_snapshot(
      &snapshot(vec![(
        "consume",
        async_component_function_entry(
          "defwasm-import consume (stream) |host |consume",
          vec![readable_byte_stream_type()],
          Arc::new(CalcitTypeAnnotation::Unit),
        ),
      )]),
      None,
    )
    .expect("reject imported stream consumer");
    assert!(
      imported
        .diagnostics
        .iter()
        .any(|item| item.code == "E_COMPONENT_IR_STREAM_DIRECTION")
    );

    let escaped = export_component_snapshot(
      &snapshot(vec![(
        "identity",
        async_component_function_entry(
          "defwasm-export identity (stream) stream",
          vec![Arc::new(CalcitTypeAnnotation::List(readable_byte_stream_type()))],
          readable_byte_stream_type(),
        ),
      )]),
      None,
    )
    .expect("reject nested and escaping streams");
    assert!(escaped.diagnostics.iter().any(|item| item.code == "E_COMPONENT_IR_STREAM_NESTED"));
    assert!(escaped.diagnostics.iter().any(|item| item.code == "E_COMPONENT_IR_STREAM_ESCAPE"));
  }

  fn snapshot(definitions: Vec<(&str, CodeEntry)>) -> Snapshot {
    Snapshot {
      package: "test-package".to_owned(),
      about: None,
      version: "0.1.0".to_owned(),
      targets: Vec::new(),
      entries: HashMap::new(),
      verification: crate::snapshot::VerificationConfig::default(),
      files: HashMap::from([(
        "test.ffi".to_owned(),
        FileInSnapShot {
          ns: NsEntry {
            doc: String::new(),
            code: Cirru::List(vec![]),
          },
          defs: definitions.into_iter().map(|(name, entry)| (name.to_owned(), entry)).collect(),
        },
      )]),
      active_entry: "default".to_owned(),
    }
  }

  fn native_metadata(symbol: &str) -> Edn {
    Edn::map_from_iter([
      (Edn::tag("backend"), Edn::tag("native")),
      (Edn::tag("invoke"), Edn::tag("sync")),
      (Edn::tag("kind"), Edn::tag("dylib-method")),
      (Edn::tag("symbol"), Edn::str(symbol)),
      (Edn::tag("transport"), Edn::tag("edn-buffer-v1")),
    ])
  }

  #[test]
  fn exports_directional_component_contract_deterministically() {
    let build = || {
      export_component_snapshot(
        &snapshot(vec![
          (
            "host-upcase",
            component_function_entry(
              "defwasm-import host-upcase (text) |host |string-upcase",
              vec![Arc::new(CalcitTypeAnnotation::String)],
              Arc::new(CalcitTypeAnnotation::String),
            ),
          ),
          (
            "add",
            component_function_entry(
              "defwasm-export add (a b) (&+ a b)",
              vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)],
              Arc::new(CalcitTypeAnnotation::Number),
            ),
          ),
        ]),
        None,
      )
      .expect("export component contract")
    };
    let report = build();

    assert_eq!(report.interface.version, COMPONENT_INTERFACE_IR_VERSION);
    assert_eq!(report.summary.supported, 2, "component diagnostics: {:?}", report.diagnostics);
    assert!(report.diagnostics.is_empty());
    assert_eq!(report.interface.definitions[0].id, "test.ffi/add");
    assert_eq!(report.interface.definitions[0].direction, ComponentDirection::Export);
    assert_eq!(report.interface.definitions[0].invocation, ComponentInvocation::Sync);
    assert_eq!(report.interface.definitions[0].module, None);
    assert_eq!(report.interface.definitions[0].symbol, "add");
    assert_eq!(report.interface.definitions[1].direction, ComponentDirection::Import);
    assert_eq!(report.interface.definitions[1].invocation, ComponentInvocation::Sync);
    assert_eq!(report.interface.definitions[1].module.as_deref(), Some("host"));
    assert_eq!(report.interface.definitions[1].symbol, "string-upcase");
    assert_eq!(report, build());
  }

  #[test]
  fn preserves_explicit_async_invocation_without_changing_the_signature() {
    let args = vec![Arc::new(CalcitTypeAnnotation::String)];
    let result = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String)]),
    ));
    let sync = export_component_snapshot(
      &snapshot(vec![(
        "fetch",
        component_function_entry("defwasm-export fetch (url) url", args.clone(), result.clone()),
      )]),
      None,
    )
    .expect("export sync Component contract");
    let asynchronous = export_component_snapshot(
      &snapshot(vec![(
        "fetch",
        async_component_function_entry("defwasm-export fetch (url) url", args, result),
      )]),
      None,
    )
    .expect("export async Component contract");

    let sync_definition = &sync.interface.definitions[0];
    let async_definition = &asynchronous.interface.definitions[0];
    assert_eq!(sync_definition.invocation, ComponentInvocation::Sync);
    assert_eq!(async_definition.invocation, ComponentInvocation::Async);
    assert_eq!(sync_definition.signature, async_definition.signature);
    assert_ne!(sync_definition.logical_schema, async_definition.logical_schema);
    assert_ne!(sync.revision, asynchronous.revision);
    assert!(format_component_human_report(&asynchronous).contains("invocation=async"));
  }

  #[test]
  fn exports_every_numeric_refinement_without_guessing_from_number() {
    let refinements = [
      CalcitNumericRefinement::Int8,
      CalcitNumericRefinement::UInt8,
      CalcitNumericRefinement::Int16,
      CalcitNumericRefinement::UInt16,
      CalcitNumericRefinement::Int32,
      CalcitNumericRefinement::UInt32,
      CalcitNumericRefinement::Int64,
      CalcitNumericRefinement::UInt64,
      CalcitNumericRefinement::Float32,
      CalcitNumericRefinement::Float64,
    ];
    let report = export_component_snapshot(
      &snapshot(vec![(
        "numeric-widths",
        component_function_entry(
          "defwasm-export numeric-widths (i8 u8 i16 u16 i32 u32 i64 u64 f32 f64 number) number",
          refinements
            .into_iter()
            .map(|kind| Arc::new(CalcitTypeAnnotation::Numeric(kind)))
            .chain(std::iter::once(Arc::new(CalcitTypeAnnotation::Number)))
            .collect(),
          Arc::new(CalcitTypeAnnotation::Number),
        ),
      )]),
      None,
    )
    .expect("export numeric Component contract");

    let signature = report.interface.definitions[0]
      .signature
      .as_ref()
      .expect("supported numeric signature");
    assert_eq!(
      signature.parameters.iter().map(|parameter| &parameter.type_ir).collect::<Vec<_>>(),
      [
        &FfiTypeIr::Int8,
        &FfiTypeIr::UInt8,
        &FfiTypeIr::Int16,
        &FfiTypeIr::UInt16,
        &FfiTypeIr::Int32,
        &FfiTypeIr::UInt32,
        &FfiTypeIr::Int64,
        &FfiTypeIr::UInt64,
        &FfiTypeIr::Float32,
        &FfiTypeIr::Float64,
        &FfiTypeIr::Number,
      ]
    );
    let encoded = serde_json::to_value(&report.interface).expect("serialize numeric Component contract");
    let kinds = encoded["definitions"][0]["signature"]["parameters"]
      .as_array()
      .expect("serialized parameters")
      .iter()
      .map(|parameter| parameter["type"]["kind"].as_str().expect("scalar kind"))
      .collect::<Vec<_>>();
    assert_eq!(
      kinds,
      [
        "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64", "float32", "float64", "number"
      ]
    );
    assert_eq!(encoded["definitions"][0]["signature"]["parameters"][10]["type"]["kind"], "number");
  }

  #[test]
  fn exports_numeric_refinements_recursively_and_fingerprints_width_changes() {
    let packet = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Packet"), Arc::new(vec![])));
    let numeric_report = export_component_snapshot(
      &snapshot(vec![
        (
          "Metrics",
          data_entry("defstruct Metrics (:small Int8) (:samples (:: 'List 'Float32))"),
        ),
        ("Packet", data_entry("defenum Packet (:data Metrics UInt64) (:error String)")),
        (
          "roundtrip",
          component_function_entry(
            "defwasm-export roundtrip (packet) packet",
            vec![packet],
            Arc::new(CalcitTypeAnnotation::TypeRef(
              Arc::from("Result"),
              Arc::new(vec![
                Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt16)),
                Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Float64)),
              ]),
            )),
          ),
        ),
      ]),
      None,
    )
    .expect("export recursively nested numeric refinements");

    assert!(
      numeric_report.diagnostics.is_empty(),
      "numeric diagnostics: {:?}",
      numeric_report.diagnostics
    );
    let metrics = numeric_report
      .interface
      .declarations
      .iter()
      .find(|declaration| declaration.id() == "test.ffi/Metrics")
      .expect("reachable Metrics declaration");
    let FfiTypeDeclarationIr::Struct { fields, .. } = metrics else {
      panic!("Metrics must remain a Struct declaration")
    };
    assert!(matches!(
      fields.iter().find(|field| field.name == "small").map(|field| &field.type_ir),
      Some(FfiTypeIr::Int8)
    ));
    assert!(matches!(
      fields.iter().find(|field| field.name == "samples").map(|field| &field.type_ir),
      Some(FfiTypeIr::List { item }) if matches!(item.as_ref(), FfiTypeIr::Float32)
    ));
    let packet = numeric_report
      .interface
      .declarations
      .iter()
      .find(|declaration| declaration.id() == "test.ffi/Packet")
      .expect("reachable Packet declaration");
    assert!(matches!(
      packet,
      FfiTypeDeclarationIr::Enum { variants, .. }
        if matches!(variants[0].payload.as_slice(), [FfiTypeIr::Struct { .. }, FfiTypeIr::UInt64])
    ));
    assert!(matches!(
      numeric_report.interface.definitions[0].signature.as_ref().expect("supported signature").result,
      FfiTypeIr::Result { ref ok, ref error }
        if matches!(ok.as_ref(), FfiTypeIr::UInt16) && matches!(error.as_ref(), FfiTypeIr::Float64)
    ));

    let number_report = export_component_snapshot(
      &snapshot(vec![(
        "roundtrip",
        component_function_entry(
          "defwasm-export roundtrip (number) number",
          vec![Arc::new(CalcitTypeAnnotation::Number)],
          Arc::new(CalcitTypeAnnotation::Number),
        ),
      )]),
      None,
    )
    .expect("export Number contract");
    let float64_report = export_component_snapshot(
      &snapshot(vec![(
        "roundtrip",
        component_function_entry(
          "defwasm-export roundtrip (number) number",
          vec![Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Float64))],
          Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Float64)),
        ),
      )]),
      None,
    )
    .expect("export Float64 contract");
    assert_ne!(number_report.revision, float64_report.revision);
  }

  #[test]
  fn component_contract_reuses_reachable_types_and_rejects_generic_nominals() {
    let person = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Person"), Arc::new(vec![])));
    let generic_box = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("test.ffi/Box"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    ));
    let report = export_component_snapshot(
      &snapshot(vec![
        ("Person", data_entry("defstruct Person (:name 'String)")),
        ("Box", data_entry("defstruct Box (T) (:value T)")),
        (
          "person-name",
          component_function_entry(
            "defwasm-export person-name (person) (.name person)",
            vec![person],
            Arc::new(CalcitTypeAnnotation::String),
          ),
        ),
        (
          "boxed-name",
          component_function_entry(
            "defwasm-export boxed-name (box) (.value box)",
            vec![generic_box],
            Arc::new(CalcitTypeAnnotation::String),
          ),
        ),
      ]),
      None,
    )
    .expect("export composite component contract");

    assert_eq!(report.summary.supported, 1);
    assert_eq!(report.summary.unsupported, 1);
    assert!(matches!(
      report.interface.declarations.as_slice(),
      [FfiTypeDeclarationIr::Struct { id, .. }] if id == "test.ffi/Person"
    ));
    assert!(
      report
        .diagnostics
        .iter()
        .any(|item| item.code == "E_COMPONENT_IR_UNSUPPORTED_GENERIC" && item.phase == "component-interface-ir")
    );
  }

  #[test]
  fn component_contract_rewrites_diagnostic_versions_in_messages_and_suggestions() {
    let missing_argument = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Box"), Arc::new(vec![])));
    let report = export_component_snapshot(
      &snapshot(vec![
        ("Box", data_entry("defstruct Box (T) (:value T)")),
        (
          "read-box",
          component_function_entry(
            "defwasm-export read-box (box) box",
            vec![missing_argument],
            Arc::new(CalcitTypeAnnotation::String),
          ),
        ),
      ]),
      None,
    )
    .expect("export rejected Component contract");

    let diagnostic = report
      .diagnostics
      .iter()
      .find(|item| item.code == "E_FFI_IR_TYPE_ARGUMENT_ARITY")
      .expect("type argument arity diagnostic");
    assert_eq!(diagnostic.phase, "component-interface-ir");
    assert!(diagnostic.suggestion.contains("Component Interface IR v4"));
    assert!(!diagnostic.suggestion.contains("FFI Interface IR v3"));
    assert!(!diagnostic.suggestion.contains("Component Component"));
  }

  #[test]
  fn bundled_component_schema_matches_interface_version() {
    let schema: serde_json::Value = serde_json::from_str(COMPONENT_INTERFACE_IR_SCHEMA).expect("parse component schema");
    assert_eq!(schema["$id"], COMPONENT_INTERFACE_IR_SCHEMA_ID);
    assert_eq!(schema["properties"]["version"]["const"], COMPONENT_INTERFACE_IR_VERSION);
  }

  #[test]
  fn bundled_component_schema_scopes_streams_to_async_export_parameters() {
    let schema: serde_json::Value = serde_json::from_str(COMPONENT_INTERFACE_IR_SCHEMA).expect("parse component schema");
    let signature_branch = &schema["$defs"]["definition"]["allOf"][0];

    assert_eq!(signature_branch["if"]["properties"]["direction"]["const"], "export");
    assert_eq!(signature_branch["if"]["properties"]["invocation"]["const"], "async");
    assert_eq!(
      signature_branch["then"]["properties"]["signature"]["oneOf"][1]["$ref"],
      "#/$defs/asyncExportFunctionSignature"
    );
    assert_eq!(
      signature_branch["else"]["properties"]["signature"]["oneOf"][1]["$ref"],
      "ffi-interface-ir-v3.schema.json#/$defs/functionSignature"
    );
    assert_eq!(
      schema["$defs"]["asyncExportFunctionSignature"]["properties"]["result"]["$ref"],
      "ffi-interface-ir-v3.schema.json#/$defs/type"
    );
    assert_eq!(
      schema["$defs"]["asyncExportFunctionSignature"]["properties"]["parameters"]["items"]["$ref"],
      "#/$defs/parameter"
    );
  }

  #[test]
  fn component_contract_rejects_duplicate_symbols_and_non_fixed_arity() {
    let report = export_component_snapshot(
      &snapshot(vec![
        (
          "host-one",
          component_function_entry(
            "defwasm-import host-one (value) |host |same",
            vec![Arc::new(CalcitTypeAnnotation::Number)],
            Arc::new(CalcitTypeAnnotation::Number),
          ),
        ),
        (
          "host-two",
          component_function_entry(
            "defwasm-import host-two (value) |host |same",
            vec![Arc::new(CalcitTypeAnnotation::Number)],
            Arc::new(CalcitTypeAnnotation::Number),
          ),
        ),
        (
          "optional",
          component_function_entry(
            "defwasm-export optional (value ? fallback) value",
            vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::Number)],
            Arc::new(CalcitTypeAnnotation::Number),
          ),
        ),
      ]),
      None,
    )
    .expect("export rejected component boundaries");

    assert_eq!(report.summary.supported, 0);
    assert_eq!(report.summary.unsupported, 3);
    assert_eq!(
      report
        .diagnostics
        .iter()
        .filter(|item| item.code == "E_COMPONENT_IR_SYMBOL_CONFLICT")
        .count(),
      2
    );
    assert!(
      report
        .diagnostics
        .iter()
        .any(|item| item.code == "E_COMPONENT_IR_UNSUPPORTED_ARITY")
    );
  }

  fn diagnostic_codes(report: &FfiExportReport) -> HashSet<&str> {
    report.diagnostics.iter().map(|diagnostic| diagnostic.code.as_str()).collect()
  }

  #[test]
  fn exports_supported_functions_in_definition_order() {
    let report = export_snapshot(
      &snapshot(vec![
        (
          "z-last",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::String)],
            Arc::new(CalcitTypeAnnotation::Bool),
            native_metadata("z_last"),
          ),
        ),
        (
          "a-first",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))],
            Arc::new(CalcitTypeAnnotation::Unit),
            native_metadata("a_first"),
          ),
        ),
      ]),
      None,
    )
    .expect("export supported FFI definitions");

    assert_eq!(report.interface.version, FFI_INTERFACE_IR_VERSION);
    assert_eq!(report.interface.definitions[0].id, "test.ffi/a-first");
    assert_eq!(report.interface.definitions[1].id, "test.ffi/z-last");
    assert_eq!(report.summary.supported, 2);
    assert_eq!(report.summary.unsupported, 0);
    assert!(report.diagnostics.is_empty());
    assert!(report.revision.starts_with("md5:"));
  }

  #[test]
  fn exports_reachable_struct_enum_option_and_result_declarations() {
    let person = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Person"), Arc::new(vec![])));
    let outcome = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Outcome"), Arc::new(vec![])));
    let result = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("Result"),
      Arc::new(vec![outcome, Arc::new(CalcitTypeAnnotation::String)]),
    ));
    let report = export_snapshot(
      &snapshot(vec![
        (
          "Person",
          data_entry("defstruct Person (:name 'String) (:nickname (:: 'Option 'String))"),
        ),
        ("Outcome", data_entry("defenum Outcome (:ok Person) (:err 'String)")),
        ("roundtrip", function_entry(vec![person], result, native_metadata("roundtrip"))),
      ]),
      None,
    )
    .expect("export reachable composite declarations");

    assert_eq!(report.summary.supported, 1);
    assert!(report.diagnostics.is_empty());
    assert_eq!(
      report
        .interface
        .declarations
        .iter()
        .map(FfiTypeDeclarationIr::id)
        .collect::<Vec<_>>(),
      ["test.ffi/Outcome", "test.ffi/Person"]
    );
    assert!(matches!(
      report.interface.definitions[0].signature.as_ref().expect("supported signature").parameters[0].type_ir,
      FfiTypeIr::Struct { ref id, ref arguments } if id == "test.ffi/Person" && arguments.is_empty()
    ));
    assert!(matches!(
      report.interface.definitions[0].signature.as_ref().expect("supported signature").result,
      FfiTypeIr::Result { ref ok, ref error }
        if matches!(ok.as_ref(), FfiTypeIr::Enum { id, arguments } if id == "test.ffi/Outcome" && arguments.is_empty())
          && matches!(error.as_ref(), FfiTypeIr::String)
    ));
    let person_declaration = report
      .interface
      .declarations
      .iter()
      .find(|declaration| declaration.id() == "test.ffi/Person")
      .expect("person declaration");
    assert!(matches!(
      person_declaration,
      FfiTypeDeclarationIr::Struct { fields, .. }
        if matches!(fields[1].type_ir, FfiTypeIr::Option { ref item } if matches!(item.as_ref(), FfiTypeIr::String))
    ));
  }

  #[test]
  fn indexes_local_declarations_by_nominal_name_instead_of_binding_name() {
    let person = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Person"), Arc::new(vec![])));
    let report = export_snapshot(
      &snapshot(vec![
        ("PersonShape", data_entry("defstruct Person (:name 'String)")),
        (
          "read-person",
          function_entry(vec![person], Arc::new(CalcitTypeAnnotation::String), native_metadata("read_person")),
        ),
      ]),
      None,
    )
    .expect("export nominal declaration stored behind a differently named binding");

    assert_eq!(report.summary.supported, 1);
    assert!(report.diagnostics.is_empty());
    assert!(matches!(
      report.interface.declarations.as_slice(),
      [FfiTypeDeclarationIr::Struct { id, name, .. }] if id == "test.ffi/Person" && name == "Person"
    ));
    assert!(matches!(
      report.interface.definitions[0].signature.as_ref().expect("supported signature").parameters[0].type_ir,
      FfiTypeIr::Struct { ref id, ref arguments } if id == "test.ffi/Person" && arguments.is_empty()
    ));
  }

  #[test]
  fn exports_named_union_and_opaque_ffi_resource_in_native_ir_v4() {
    let pattern = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Pattern"), Arc::new(vec![])));
    let regex_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Regex"), Arc::new(vec![])));
    let compile_result = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("Result"),
      Arc::new(vec![regex_ref, Arc::new(CalcitTypeAnnotation::String)]),
    ));
    let report = export_snapshot(
      &snapshot(vec![
        ("Regex", data_entry("defstruct Regex (:source String) (:handle FfiResource)")),
        ("Pattern", data_entry("defunion Pattern String Regex")),
        (
          "compile-regex",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::String)],
            compile_result,
            native_metadata("compile_regex"),
          ),
        ),
        (
          "is-match",
          function_entry(
            vec![pattern, Arc::new(CalcitTypeAnnotation::String)],
            Arc::new(CalcitTypeAnnotation::Bool),
            native_metadata("is_match"),
          ),
        ),
      ]),
      None,
    )
    .expect("export named union and opaque FfiResource");

    assert_eq!(report.summary.supported, 2);
    assert_eq!(report.summary.unsupported, 0);
    assert!(report.diagnostics.is_empty(), "unexpected diagnostics: {:?}", report.diagnostics);

    assert!(report.interface.declarations.iter().any(|decl| matches!(
      decl,
      FfiTypeDeclarationIr::Struct { id, name, fields, .. }
        if id == "test.ffi/Regex"
          && name == "Regex"
          && matches!(
            fields.as_slice(),
            [
              FfiStructFieldIr { name: f0, type_ir: FfiTypeIr::FfiResource },
              FfiStructFieldIr { name: f1, type_ir: FfiTypeIr::String },
            ] if f0 == "handle" && f1 == "source"
          )
    )));
    assert!(report.interface.declarations.iter().any(|decl| matches!(
      decl,
      FfiTypeDeclarationIr::Union { id, name, members, .. }
        if id == "test.ffi/Pattern"
          && name == "Pattern"
          && matches!(
            members.as_slice(),
            [
              FfiTypeIr::String,
              FfiTypeIr::Struct { id: struct_id, arguments }
            ] if struct_id == "test.ffi/Regex" && arguments.is_empty()
          )
    )));
    let is_match = report
      .interface
      .definitions
      .iter()
      .find(|def| def.name == "is-match")
      .expect("is-match definition");
    assert_eq!(
      is_match.signature.as_ref().expect("supported signature").parameters[0].type_ir,
      FfiTypeIr::Union {
        id: "test.ffi/Pattern".to_owned()
      }
    );
  }

  #[test]
  fn rejects_invalid_union_shapes_in_native_ir_v4() {
    let single = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Single"), Arc::new(vec![])));
    let dup = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Dup"), Arc::new(vec![])));
    let bad_dyn = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/BadDyn"), Arc::new(vec![])));
    let applied = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("test.ffi/ValidUnion"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    ));
    let report = export_snapshot(
      &snapshot(vec![
        ("Single", data_entry("defunion Single String")),
        ("Dup", data_entry("defunion Dup String String")),
        ("BadDyn", data_entry("defunion BadDyn String Dynamic")),
        ("ValidUnion", data_entry("defunion ValidUnion String Number")),
        (
          "use-single",
          function_entry(vec![single], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("use_single")),
        ),
        (
          "use-dup",
          function_entry(vec![dup], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("use_dup")),
        ),
        (
          "use-bad-dyn",
          function_entry(vec![bad_dyn], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("use_bad_dyn")),
        ),
        (
          "use-applied",
          function_entry(vec![applied], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("use_applied")),
        ),
      ]),
      None,
    )
    .expect("inventory invalid union shapes");

    assert_eq!(report.summary.supported, 0);
    assert_eq!(report.summary.unsupported, 4);
    let by_def = |name: &str| {
      report
        .interface
        .definitions
        .iter()
        .find(|def| def.name == name)
        .expect("definition")
        .diagnostic_codes
        .clone()
    };
    assert_eq!(by_def("use-single"), vec!["E_FFI_IR_UNSUPPORTED_TYPE"]);
    assert_eq!(by_def("use-dup"), vec!["E_FFI_IR_UNSUPPORTED_TYPE"]);
    assert_eq!(by_def("use-bad-dyn"), vec!["E_FFI_IR_DYNAMIC_TYPE"]);
    assert_eq!(by_def("use-applied"), vec!["E_FFI_IR_TYPE_ARGUMENT_ARITY"]);
  }

  #[test]
  fn component_ir_v4_still_rejects_named_union_and_native_ffi_resource() {
    let value = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Value"), Arc::new(vec![])));
    let report = export_component_snapshot(
      &snapshot(vec![
        ("Value", data_entry("defunion Value String Number")),
        (
          "read-value",
          component_function_entry(
            "defwasm-export read-value (v) |ok",
            vec![value],
            Arc::new(CalcitTypeAnnotation::String),
          ),
        ),
        (
          "take-resource",
          component_function_entry(
            "defwasm-export take-resource (r) |ok",
            vec![Arc::new(CalcitTypeAnnotation::FfiResource)],
            Arc::new(CalcitTypeAnnotation::String),
          ),
        ),
      ]),
      None,
    )
    .expect("inventory component union and resource rejections");

    assert_eq!(report.summary.supported, 0);
    assert_eq!(report.summary.unsupported, 2);
    for def in &report.interface.definitions {
      assert_eq!(def.diagnostic_codes, vec!["E_FFI_IR_UNSUPPORTED_TYPE"]);
    }
  }

  #[test]
  fn duplicate_nominal_declaration_bindings_are_ambiguous_and_deterministic() {
    let export = |type_name: &str| {
      export_snapshot(
        &snapshot(vec![
          ("PersonText", data_entry("defstruct Person (:value 'String)")),
          ("PersonNumber", data_entry("defstruct Person (:value 'Number)")),
          (
            "read-person",
            function_entry(
              vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(type_name), Arc::new(vec![])))],
              Arc::new(CalcitTypeAnnotation::Unit),
              native_metadata("read_person"),
            ),
          ),
        ]),
        None,
      )
      .expect("inventory duplicate nominal declarations")
    };
    let report = export("test.ffi/Person");

    assert_eq!(report.summary.unsupported, 1);
    assert!(report.interface.definitions[0].signature.is_none());
    let ambiguity = report
      .diagnostics
      .iter()
      .find(|diagnostic| diagnostic.code == "E_FFI_IR_DECLARATION_AMBIGUOUS")
      .expect("duplicate nominal declarations must be rejected");
    assert!(ambiguity.message.contains("test.ffi/PersonNumber, test.ffi/PersonText"));
    assert_eq!(
      ambiguity.suggestion,
      "Keep exactly one local defstruct/defenum source for this namespace-qualified nominal type."
    );
    assert_eq!(
      report,
      export("test.ffi/Person"),
      "duplicate declaration diagnostics must be deterministic"
    );

    let unqualified = export("Person");
    let unqualified_ambiguity = unqualified
      .diagnostics
      .iter()
      .find(|diagnostic| diagnostic.code == "E_FFI_IR_DECLARATION_AMBIGUOUS")
      .expect("unqualified duplicate nominal declarations must be rejected");
    assert_eq!(
      unqualified_ambiguity.suggestion,
      "Use a namespace-qualified declaration ID; if it remains ambiguous, keep exactly one local defstruct/defenum source for that nominal type."
    );
  }

  #[test]
  fn unresolved_named_type_fails_before_generation() {
    let export = || {
      export_snapshot(
        &snapshot(vec![(
          "read",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::TypeRef(
              Arc::from("missing/Thing"),
              Arc::new(vec![]),
            ))],
            Arc::new(CalcitTypeAnnotation::Unit),
            native_metadata("read"),
          ),
        )]),
        None,
      )
      .expect("inventory unresolved named type")
    };
    let report = export();

    assert_eq!(report.summary.unsupported, 1);
    assert!(report.interface.definitions[0].signature.is_none());
    assert!(diagnostic_codes(&report).contains("E_FFI_IR_DECLARATION_MISSING"));
    assert_eq!(report, export(), "unresolved declaration diagnostics must be deterministic");
  }

  #[test]
  fn classifies_core_host_managed_capabilities_separately_from_missing_declarations() {
    let export = || {
      export_snapshot(
        &snapshot(vec![(
          "serve",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::TypeRef(
              Arc::from("calcit.core/FfiResponse"),
              Arc::new(vec![]),
            ))],
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("FfiTask"), Arc::new(vec![]))),
            native_metadata("serve"),
          ),
        )]),
        None,
      )
      .expect("inventory host-managed core capabilities")
    };
    let report = export();

    assert_eq!(report.summary.unsupported, 1);
    assert_eq!(report.summary.diagnostics, 2);
    assert!(report.interface.definitions[0].signature.is_none());
    assert!(
      report
        .diagnostics
        .iter()
        .all(|diagnostic| diagnostic.code == "E_FFI_IR_HOST_MANAGED_TYPE")
    );
    assert_eq!(
      report
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.path.as_str())
        .collect::<Vec<_>>(),
      ["signature.parameters.0.type", "signature.result"]
    );
    assert_eq!(report, export(), "host-managed capability diagnostics must be deterministic");
  }

  #[test]
  fn prefers_a_local_declaration_over_the_unqualified_core_capability_name() {
    let report = export_snapshot(
      &snapshot(vec![
        ("FfiTask", data_entry("defstruct FfiTask (:id String)")),
        (
          "read-task",
          function_entry(
            vec![],
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("FfiTask"), Arc::new(vec![]))),
            native_metadata("read_task"),
          ),
        ),
      ]),
      None,
    )
    .expect("export local declaration shadowing a core capability name");

    assert_eq!(report.summary.supported, 1);
    assert!(report.diagnostics.is_empty());
    assert!(matches!(
      report.interface.definitions[0].signature.as_ref().expect("supported signature").result,
      FfiTypeIr::Struct { ref id, ref arguments } if id == "test.ffi/FfiTask" && arguments.is_empty()
    ));
  }

  #[test]
  fn rejects_declaration_type_argument_arity_mismatch() {
    let report = export_snapshot(
      &snapshot(vec![
        ("Box", data_entry("defstruct Box (T) (:value T)")),
        (
          "read-box",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Box"), Arc::new(vec![])))],
            Arc::new(CalcitTypeAnnotation::Unit),
            native_metadata("read_box"),
          ),
        ),
      ]),
      None,
    )
    .expect("inventory declaration with wrong type argument arity");

    assert_eq!(report.summary.unsupported, 1);
    assert!(report.interface.definitions[0].signature.is_none());
    assert!(diagnostic_codes(&report).contains("E_FFI_IR_TYPE_ARGUMENT_ARITY"));
  }

  #[test]
  fn preserves_generic_declaration_parameters_with_monomorphic_application() {
    let report = export_snapshot(
      &snapshot(vec![
        ("Box", data_entry("defstruct Box (T) (:value T)")),
        (
          "read-box",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::TypeRef(
              Arc::from("test.ffi/Box"),
              Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
            ))],
            Arc::new(CalcitTypeAnnotation::Unit),
            native_metadata("read_box"),
          ),
        ),
      ]),
      None,
    )
    .expect("export generic declaration with monomorphic call site");

    assert_eq!(report.summary.supported, 1);
    assert!(matches!(
      &report.interface.declarations[0],
      FfiTypeDeclarationIr::Struct { type_parameters, fields, .. }
        if type_parameters == &["T"]
          && matches!(fields[0].type_ir, FfiTypeIr::TypeParameter { ref name } if name == "T")
    ));
    assert!(matches!(
      report.interface.definitions[0].signature.as_ref().expect("supported signature").parameters[0].type_ir,
      FfiTypeIr::Struct { ref arguments, .. } if matches!(arguments.as_slice(), [FfiTypeIr::Number])
    ));
  }

  #[test]
  fn namespace_qualified_declaration_ids_do_not_collide() {
    let file = |definitions: Vec<(&str, CodeEntry)>| FileInSnapShot {
      ns: NsEntry {
        doc: String::new(),
        code: Cirru::List(vec![]),
      },
      defs: definitions.into_iter().map(|(name, entry)| (name.to_owned(), entry)).collect(),
    };
    let source = Snapshot {
      package: "test-package".to_owned(),
      about: None,
      version: "0.1.0".to_owned(),
      targets: Vec::new(),
      entries: HashMap::new(),
      verification: crate::snapshot::VerificationConfig::default(),
      files: HashMap::from([
        (
          "alpha.ffi".to_owned(),
          file(vec![
            ("Person", data_entry("defstruct Person (:name 'String)")),
            (
              "read",
              function_entry(
                vec![Arc::new(CalcitTypeAnnotation::TypeRef(
                  Arc::from("alpha.ffi/Person"),
                  Arc::new(vec![]),
                ))],
                Arc::new(CalcitTypeAnnotation::Unit),
                native_metadata("alpha_read"),
              ),
            ),
          ]),
        ),
        (
          "beta.ffi".to_owned(),
          file(vec![
            ("Person", data_entry("defstruct Person (:name 'String)")),
            (
              "read",
              function_entry(
                vec![Arc::new(CalcitTypeAnnotation::TypeRef(
                  Arc::from("beta.ffi/Person"),
                  Arc::new(vec![]),
                ))],
                Arc::new(CalcitTypeAnnotation::Unit),
                native_metadata("beta_read"),
              ),
            ),
          ]),
        ),
      ]),
      active_entry: "default".to_owned(),
    };
    let report = export_snapshot(&source, None).expect("export same-name declarations from two namespaces");

    assert_eq!(report.summary.supported, 2);
    assert_eq!(
      report
        .interface
        .declarations
        .iter()
        .map(FfiTypeDeclarationIr::id)
        .collect::<Vec<_>>(),
      ["alpha.ffi/Person", "beta.ffi/Person"]
    );
  }

  #[test]
  fn unrelated_declarations_do_not_change_interface_revision() {
    let binding = || {
      function_entry(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::String),
        native_metadata("read"),
      )
    };
    let without_declaration = export_snapshot(&snapshot(vec![("read", binding())]), None).expect("baseline export");
    let with_declaration = export_snapshot(
      &snapshot(vec![
        ("Unused", data_entry("defstruct Unused (:value 'Dynamic)")),
        ("read", binding()),
      ]),
      None,
    )
    .expect("export with unrelated declaration");

    assert!(with_declaration.interface.declarations.is_empty());
    assert_eq!(without_declaration.revision, with_declaration.revision);
  }

  #[test]
  fn emits_deterministic_diagnostics_without_dynamic_fallback() {
    let report = export_snapshot(
      &snapshot(vec![(
        "dynamic-call",
        function_entry(
          vec![DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone()))],
          DYNAMIC_TYPE.clone(),
          Edn::map_from_iter([(Edn::tag("symbol"), Edn::str("dynamic_call"))]),
        ),
      )]),
      None,
    )
    .expect("export unsupported FFI definition inventory");

    assert_eq!(report.summary.supported, 0);
    assert_eq!(report.summary.unsupported, 1);
    assert!(report.interface.definitions[0].signature.is_none());
    let codes = diagnostic_codes(&report);
    assert!(codes.contains("E_FFI_IR_DYNAMIC_TYPE"));
    assert!(codes.contains("E_FFI_IR_BACKEND_REQUIRED"));
    assert_eq!(
      report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "E_FFI_IR_DYNAMIC_TYPE")
        .map(|diagnostic| diagnostic.path.as_str())
        .collect::<Vec<_>>(),
      [
        "signature.parameters.0.type",
        "signature.parameters.1.type.item",
        "signature.result"
      ]
    );
  }

  #[test]
  fn classifies_typed_and_untyped_callbacks_with_stable_paths() {
    let callback = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::String)],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let export = || {
      export_snapshot(
        &snapshot(vec![(
          "watch",
          function_entry(
            vec![callback.clone(), Arc::new(CalcitTypeAnnotation::DynFn)],
            Arc::new(CalcitTypeAnnotation::Unit),
            native_metadata("watch"),
          ),
        )]),
        None,
      )
      .expect("inventory callback boundaries")
    };
    let report = export();

    assert_eq!(report.summary.supported, 0);
    assert_eq!(report.summary.unsupported, 1);
    assert_eq!(report.summary.diagnostics, 2);
    assert!(
      report
        .diagnostics
        .iter()
        .all(|diagnostic| diagnostic.code == "E_FFI_IR_CALLBACK_TYPE")
    );
    assert_eq!(
      report
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.path.as_str())
        .collect::<Vec<_>>(),
      ["signature.parameters.0.type", "signature.parameters.1.type"]
    );
    assert_eq!(report, export(), "callback diagnostics must be deterministic");
  }

  #[test]
  fn preserves_macro_kind_when_classifying_nested_function_annotations() {
    let macro_schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![DYNAMIC_TYPE.clone()],
      return_type: DYNAMIC_TYPE.clone(),
      fn_kind: SchemaKind::Macro,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let report = export_snapshot(
      &snapshot(vec![(
        "expand",
        function_entry(vec![macro_schema], Arc::new(CalcitTypeAnnotation::Unit), native_metadata("expand")),
      )]),
      None,
    )
    .expect("inventory nested macro schema");

    assert_eq!(report.summary.supported, 0);
    assert_eq!(report.summary.unsupported, 1);
    assert_eq!(report.summary.diagnostics, 1);
    assert_eq!(report.diagnostics[0].code, "E_FFI_IR_UNSUPPORTED_TYPE");
    assert_eq!(report.diagnostics[0].path, "signature.parameters.0.type");
    assert!(report.diagnostics[0].message.contains("macro schema"));
    assert!(
      report.diagnostics[0]
        .suggestion
        .contains("Keep macros outside runtime FFI signatures")
    );
  }

  #[test]
  fn ignores_snapshot_placeholders_and_capability_only_metadata() {
    let report = export_snapshot(
      &snapshot(vec![
        (
          "empty-wrapper",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::String)],
            Arc::new(CalcitTypeAnnotation::String),
            Edn::map_from_iter(Vec::<(Edn, Edn)>::new()),
          ),
        ),
        (
          "capability-wrapper",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::String)],
            Arc::new(CalcitTypeAnnotation::String),
            Edn::map_from_iter([(Edn::tag("features"), Edn::tag("js-ffi"))]),
          ),
        ),
        (
          "external-object-contract",
          function_entry(
            vec![],
            Arc::new(CalcitTypeAnnotation::Unit),
            Edn::map_from_iter([
              (Edn::tag("backend"), Edn::tag("js")),
              (Edn::tag("kind"), Edn::tag("external-object")),
              (Edn::tag("target"), Edn::tag("browser")),
              (Edn::tag("names"), Edn::map_from_iter([(Edn::tag("read"), Edn::str("readValue"))])),
            ]),
          ),
        ),
      ]),
      None,
    )
    .expect("ignore non-lowering and external-object FFI metadata");

    assert_eq!(report.summary.definitions, 0);
    assert!(report.diagnostics.is_empty());
  }

  #[test]
  fn reports_malformed_non_container_metadata() {
    let report = export_snapshot(
      &snapshot(vec![(
        "malformed",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::String),
          Edn::str("native"),
        ),
      )]),
      None,
    )
    .expect("inventory malformed FFI metadata");

    let codes = diagnostic_codes(&report);
    assert_eq!(report.summary.unsupported, 1);
    assert!(codes.contains("E_FFI_IR_METADATA_SHAPE"));
    assert!(codes.contains("E_FFI_IR_BACKEND_REQUIRED"));
  }

  #[test]
  fn rejects_incomplete_native_lowering_before_generation() {
    let report = export_snapshot(
      &snapshot(vec![(
        "incomplete",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::String),
          Edn::map_from_iter([(Edn::tag("backend"), Edn::tag("native"))]),
        ),
      )]),
      None,
    )
    .expect("inventory incomplete native metadata");

    let codes = diagnostic_codes(&report);
    assert_eq!(report.summary.unsupported, 1);
    assert!(codes.contains("E_FFI_IR_SYMBOL_REQUIRED"));
    assert!(codes.contains("E_FFI_IR_INVOKE_REQUIRED"));
    assert!(codes.contains("E_FFI_IR_TRANSPORT_REQUIRED"));
    assert_eq!(
      report.diagnostics.iter().map(|item| item.path.as_str()).collect::<Vec<_>>(),
      ["lowering.symbol", "lowering.invoke", "lowering.transport"]
    );
  }

  #[test]
  fn rejects_invalid_native_symbol_and_protocol_pair() {
    let metadata = Edn::map_from_iter([
      (Edn::tag("backend"), Edn::tag("native")),
      (Edn::tag("invoke"), Edn::tag("async")),
      (Edn::tag("symbol"), Edn::str("not-portable!")),
      (Edn::tag("transport"), Edn::tag("edn-buffer-v1")),
    ]);
    let report = export_snapshot(
      &snapshot(vec![(
        "invalid",
        function_entry(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::String),
          metadata,
        ),
      )]),
      None,
    )
    .expect("inventory invalid native metadata");

    let codes = diagnostic_codes(&report);
    assert!(codes.contains("E_FFI_IR_SYMBOL_INVALID"));
    assert!(codes.contains("E_FFI_IR_TRANSPORT_MISMATCH"));
  }

  #[test]
  fn rejects_protocol_suffixed_native_base_symbols() {
    let definitions = [
      ("sync", "edn-buffer-v1", "read_calcit_ffi_v1"),
      ("async", "async-task-v1", "watch_calcit_ffi_async_v1"),
      ("blocking-callback", "blocking-host-v1", "read_lines_calcit_ffi_blocking_v1"),
    ]
    .into_iter()
    .map(|(invoke, transport, symbol)| {
      (
        invoke,
        function_entry(
          vec![],
          Arc::new(CalcitTypeAnnotation::Unit),
          Edn::map_from_iter([
            (Edn::tag("backend"), Edn::tag("native")),
            (Edn::tag("invoke"), Edn::tag(invoke)),
            (Edn::tag("symbol"), Edn::str(symbol)),
            (Edn::tag("transport"), Edn::tag(transport)),
          ]),
        ),
      )
    })
    .collect();
    let report = export_snapshot(&snapshot(definitions), None).expect("inventory protocol-suffixed symbols");

    assert_eq!(report.summary.supported, 0);
    assert_eq!(report.summary.unsupported, 3);
    assert!(diagnostic_codes(&report).contains("E_FFI_IR_SYMBOL_INVALID"));
  }

  #[test]
  fn accepts_each_published_native_protocol_pair() {
    let definitions = [
      ("sync", "edn-buffer-v1"),
      ("async", "async-task-v1"),
      ("blocking-callback", "blocking-host-v1"),
    ]
    .into_iter()
    .map(|(invoke, transport)| {
      (
        invoke,
        function_entry(
          vec![],
          Arc::new(CalcitTypeAnnotation::Unit),
          Edn::map_from_iter([
            (Edn::tag("backend"), Edn::tag("native")),
            (Edn::tag("invoke"), Edn::tag(invoke)),
            (Edn::tag("symbol"), Edn::str(invoke.replace('-', "_"))),
            (Edn::tag("transport"), Edn::tag(transport)),
          ]),
        ),
      )
    })
    .collect();
    let report = export_snapshot(&snapshot(definitions), None).expect("export published native protocol pairs");

    assert_eq!(report.summary.supported, 3);
    assert_eq!(report.summary.unsupported, 0);
    assert!(report.diagnostics.is_empty());
  }

  #[test]
  fn rejects_unknown_lowering_values_and_backend_targets() {
    let definitions = vec![
      (
        "native-target",
        function_entry(
          vec![],
          Arc::new(CalcitTypeAnnotation::Unit),
          Edn::map_from_iter([
            (Edn::tag("backend"), Edn::tag("native")),
            (Edn::tag("invoke"), Edn::tag("future")),
            (Edn::tag("symbol"), Edn::str("native_target")),
            (Edn::tag("target"), Edn::tag("browser")),
            (Edn::tag("transport"), Edn::tag("rust-abi")),
          ]),
        ),
      ),
      (
        "js-target",
        function_entry(
          vec![],
          Arc::new(CalcitTypeAnnotation::Unit),
          Edn::map_from_iter([(Edn::tag("backend"), Edn::tag("js")), (Edn::tag("target"), Edn::tag("worker"))]),
        ),
      ),
      (
        "unknown-backend",
        function_entry(
          vec![],
          Arc::new(CalcitTypeAnnotation::Unit),
          Edn::map_from_iter([(Edn::tag("backend"), Edn::tag("python"))]),
        ),
      ),
    ];
    let report = export_snapshot(&snapshot(definitions), None).expect("inventory unknown lowering values");

    let codes = diagnostic_codes(&report);
    assert_eq!(report.summary.unsupported, 3);
    assert!(codes.contains("E_FFI_IR_TARGET_INVALID"));
    assert!(codes.contains("E_FFI_IR_INVOKE_UNKNOWN"));
    assert!(codes.contains("E_FFI_IR_TRANSPORT_UNKNOWN"));
    assert!(codes.contains("E_FFI_IR_BACKEND_UNKNOWN"));
  }

  #[test]
  fn invalid_lowering_diagnostics_and_revision_are_repeatable() {
    let metadata = || {
      Edn::map_from_iter([
        (Edn::tag("transport"), Edn::tag("edn-buffer-v1")),
        (Edn::tag("backend"), Edn::tag("native")),
        (Edn::tag("symbol"), Edn::str("not-portable!")),
        (Edn::tag("invoke"), Edn::tag("async")),
      ])
    };
    let make_report = || {
      export_snapshot(
        &snapshot(vec![(
          "invalid",
          function_entry(vec![], Arc::new(CalcitTypeAnnotation::Unit), metadata()),
        )]),
        None,
      )
      .expect("export repeatable invalid lowering")
    };

    assert_eq!(make_report(), make_report());
  }

  #[test]
  fn namespace_filter_is_exact_and_revision_is_stable() {
    let source = snapshot(vec![(
      "read",
      function_entry(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::String),
        native_metadata("read"),
      ),
    )]);
    let first = export_snapshot(&source, Some("test.ffi")).expect("first export");
    let second = export_snapshot(&source, Some("test.ffi")).expect("second export");
    let empty = export_snapshot(&source, Some("test.other")).expect("filtered export");

    assert_eq!(first, second);
    assert_eq!(empty.summary.definitions, 0);
  }

  #[test]
  fn metadata_map_order_does_not_change_raw_output_or_revision() {
    let metadata_a = Edn::map_from_iter([
      (Edn::tag("backend"), Edn::tag("native")),
      (Edn::tag("symbol"), Edn::str("read")),
      (Edn::tag("target"), Edn::tag("native")),
    ]);
    let metadata_b = Edn::map_from_iter([
      (Edn::tag("target"), Edn::tag("native")),
      (Edn::tag("symbol"), Edn::str("read")),
      (Edn::tag("backend"), Edn::tag("native")),
    ]);
    let make_report = |metadata| {
      export_snapshot(
        &snapshot(vec![(
          "read",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::String)],
            Arc::new(CalcitTypeAnnotation::String),
            metadata,
          ),
        )]),
        None,
      )
      .expect("export canonically ordered metadata")
    };

    let first = make_report(metadata_a);
    let second = make_report(metadata_b);
    assert_eq!(
      first.interface.definitions[0].lowering.raw,
      "({} (:backend :native) (:symbol |read) (:target :native))"
    );
    assert_eq!(
      first.interface.definitions[0].lowering.raw,
      second.interface.definitions[0].lowering.raw
    );
    assert_eq!(first.revision, second.revision);
  }

  #[test]
  fn bundled_json_schema_matches_interface_version() {
    let schema: serde_json::Value = serde_json::from_str(FFI_INTERFACE_IR_SCHEMA).expect("parse bundled FFI Interface IR schema");

    assert_eq!(schema["$id"], FFI_INTERFACE_IR_SCHEMA_ID);
    assert_eq!(schema["properties"]["version"]["const"], FFI_INTERFACE_IR_VERSION);
    assert!(
      schema["required"]
        .as_array()
        .expect("top-level required properties")
        .iter()
        .any(|property| property == "declarations")
    );
    assert!(!FFI_INTERFACE_IR_SCHEMA.contains("\"const\": \"named\""));
  }

  #[test]
  fn nominal_impls_clauses_do_not_leak_as_fields_or_variants_in_ir_v4() {
    let regex_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Regex"), Arc::new(vec![])));
    let status_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Status"), Arc::new(vec![])));
    let report = export_snapshot(
      &snapshot(vec![
        (
          "Regex",
          data_entry("defstruct Regex (:handle FfiResource) (:impls RegexTrait ExtraTrait)"),
        ),
        ("Status", data_entry("defenum Status (:ok String) (:err String) (:impls ShowTrait)")),
        (
          "compile-regex",
          function_entry(
            vec![Arc::new(CalcitTypeAnnotation::String)],
            regex_ref,
            native_metadata("compile_regex"),
          ),
        ),
        (
          "check-status",
          function_entry(
            vec![status_ref],
            Arc::new(CalcitTypeAnnotation::Bool),
            native_metadata("check_status"),
          ),
        ),
      ]),
      None,
    )
    .expect("export nominal types carrying (:impls ...) clauses");

    assert_eq!(report.summary.supported, 2);
    assert_eq!(report.summary.unsupported, 0);
    assert!(report.diagnostics.is_empty(), "unexpected diagnostics: {:?}", report.diagnostics);
    assert!(report.interface.declarations.iter().any(|decl| matches!(
      decl,
      FfiTypeDeclarationIr::Struct { id, fields, .. }
        if id == "test.ffi/Regex"
          && matches!(
            fields.as_slice(),
            [FfiStructFieldIr { name, type_ir: FfiTypeIr::FfiResource }] if name == "handle"
          )
    )));
    assert!(report.interface.declarations.iter().any(|decl| matches!(
      decl,
      FfiTypeDeclarationIr::Enum { id, variants, .. }
        if id == "test.ffi/Status"
          && matches!(
            variants.as_slice(),
            [
              FfiEnumVariantIr { name: t0, payload: p0 },
              FfiEnumVariantIr { name: t1, payload: p1 },
            ] if t0 == "err" && p0.len() == 1 && t1 == "ok" && p1.len() == 1
          )
    )));
  }

  #[test]
  fn component_boundary_preserves_declaration_order_while_native_stays_alphabetical() {
    let datetime_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Datetime"), Arc::new(vec![])));
    let status_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Status"), Arc::new(vec![])));
    let snap = snapshot(vec![
      ("Datetime", data_entry("defstruct Datetime (:seconds UInt64) (:nanoseconds UInt32)")),
      ("Status", data_entry("defenum Status (:zebra String) (:alpha UInt32) (:middle)")),
      (
        "echo-pair",
        component_function_entry(
          "defwasm-export echo-pair (dt status) dt",
          vec![datetime_ref.clone(), status_ref.clone()],
          datetime_ref,
        ),
      ),
      (
        "native-pair",
        function_entry(
          vec![
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("test.ffi/Datetime"), Arc::new(vec![]))),
            status_ref,
          ],
          Arc::new(CalcitTypeAnnotation::Unit),
          native_metadata("native_pair"),
        ),
      ),
    ]);

    let component_report = export_component_snapshot(&snap, None).expect("component boundary export");
    let component_dt_fields: Vec<&str> = component_report
      .interface
      .declarations
      .iter()
      .find_map(|decl| match decl {
        FfiTypeDeclarationIr::Struct { id, fields, .. } if id == "test.ffi/Datetime" => {
          Some(fields.iter().map(|f| f.name.as_str()).collect())
        }
        _ => None,
      })
      .expect("Datetime in component IR");
    assert_eq!(component_dt_fields, vec!["seconds", "nanoseconds"]);

    let component_status_variants: Vec<&str> = component_report
      .interface
      .declarations
      .iter()
      .find_map(|decl| match decl {
        FfiTypeDeclarationIr::Enum { id, variants, .. } if id == "test.ffi/Status" => {
          Some(variants.iter().map(|v| v.name.as_str()).collect())
        }
        _ => None,
      })
      .expect("Status in component IR");
    assert_eq!(component_status_variants, vec!["zebra", "alpha", "middle"]);

    let native_report = export_snapshot(&snap, None).expect("native boundary export");
    let native_dt_fields: Vec<&str> = native_report
      .interface
      .declarations
      .iter()
      .find_map(|decl| match decl {
        FfiTypeDeclarationIr::Struct { id, fields, .. } if id == "test.ffi/Datetime" => {
          Some(fields.iter().map(|f| f.name.as_str()).collect())
        }
        _ => None,
      })
      .expect("Datetime in native IR");
    assert_eq!(native_dt_fields, vec!["nanoseconds", "seconds"]);

    let native_status_variants: Vec<&str> = native_report
      .interface
      .declarations
      .iter()
      .find_map(|decl| match decl {
        FfiTypeDeclarationIr::Enum { id, variants, .. } if id == "test.ffi/Status" => {
          Some(variants.iter().map(|v| v.name.as_str()).collect())
        }
        _ => None,
      })
      .expect("Status in native IR");
    assert_eq!(native_status_variants, vec!["alpha", "middle", "zebra"]);

    let fallback_struct = Arc::new(CalcitStructDef {
      name: cirru_edn::EdnTag::new("FallbackStruct"),
      definition_ref: Some(Arc::from("test.ffi/FallbackStruct")),
      fields: Arc::new(vec![cirru_edn::EdnTag::new("alpha"), cirru_edn::EdnTag::new("zebra")]),
      declaration_fields: None,
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt64)),
      ]),
      field_defaults: Default::default(),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });
    let fallback_enum_proto = crate::calcit::CalcitStructValue::from_values(
      Arc::new(CalcitStructDef {
        name: cirru_edn::EdnTag::new("FallbackEnum"),
        definition_ref: Some(Arc::from("test.ffi/FallbackEnum")),
        fields: Arc::new(vec![
          cirru_edn::EdnTag::new("alpha"),
          cirru_edn::EdnTag::new("middle"),
          cirru_edn::EdnTag::new("zebra"),
        ]),
        declaration_fields: None,
        field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 3]),
        field_defaults: Default::default(),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      vec![
        Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![
          CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32).to_calcit(),
        ]))),
        Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![]))),
        Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![
          CalcitTypeAnnotation::String.to_calcit(),
        ]))),
      ],
    );
    let fallback_enum = Arc::new(CalcitEnumDef::from_struct(fallback_enum_proto).expect("valid fallback enum"));
    let empty_decls = LocalTypeDeclarations::default();
    let mut required = BTreeSet::new();
    let fallback_struct_ir = convert_declaration(
      &LocalTypeDeclaration::Struct {
        id: "test.ffi/FallbackStruct".to_owned(),
        source_id: "test.ffi/FallbackStruct".to_owned(),
        namespace: "test.ffi".to_owned(),
        nominal: (*fallback_struct).clone(),
      },
      "test.ffi/use-fallback",
      &empty_decls,
      &mut required,
      false,
      true,
    )
    .expect("fallback struct IR");
    let FfiTypeDeclarationIr::Struct { fields, .. } = fallback_struct_ir else {
      panic!("expected Struct IR");
    };
    assert_eq!(fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["alpha", "zebra"]);

    let fallback_enum_ir = convert_declaration(
      &LocalTypeDeclaration::Enum {
        id: "test.ffi/FallbackEnum".to_owned(),
        source_id: "test.ffi/FallbackEnum".to_owned(),
        namespace: "test.ffi".to_owned(),
        nominal: (*fallback_enum).clone(),
      },
      "test.ffi/use-fallback",
      &empty_decls,
      &mut required,
      false,
      true,
    )
    .expect("fallback enum IR");
    let FfiTypeDeclarationIr::Enum { variants, .. } = fallback_enum_ir else {
      panic!("expected Enum IR");
    };
    assert_eq!(
      variants.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
      vec!["alpha", "middle", "zebra"]
    );
  }

  #[test]
  fn declaration_order_metadata_does_not_affect_struct_or_enum_equality_or_hash() {
    use std::cmp::Ordering;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let make_struct = |decl: Option<Vec<&str>>| CalcitStructDef {
      name: cirru_edn::EdnTag::new("Datetime"),
      definition_ref: Some(Arc::from("test.ffi/Datetime")),
      fields: Arc::new(vec![cirru_edn::EdnTag::new("nanoseconds"), cirru_edn::EdnTag::new("seconds")]),
      declaration_fields: decl.map(|names| Arc::new(names.into_iter().map(cirru_edn::EdnTag::new).collect())),
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32)),
        Arc::new(CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt64)),
      ]),
      field_defaults: Default::default(),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    };
    let s_decl = make_struct(Some(vec!["seconds", "nanoseconds"]));
    let s_alpha = make_struct(Some(vec!["nanoseconds", "seconds"]));
    let s_none = make_struct(None);

    assert_eq!(s_decl, s_alpha);
    assert_eq!(s_decl, s_none);

    let cs_decl = Calcit::StructDef(Arc::new(s_decl.clone()));
    let cs_alpha = Calcit::StructDef(Arc::new(s_alpha.clone()));
    let cs_none = Calcit::StructDef(Arc::new(s_none.clone()));
    assert_eq!(cs_decl, cs_alpha);
    assert_eq!(cs_decl, cs_none);
    assert_eq!(cs_decl.cmp(&cs_alpha), Ordering::Equal);
    assert_eq!(cs_decl.cmp(&cs_none), Ordering::Equal);

    let hash_struct = |s: &CalcitStructDef| {
      let mut h = DefaultHasher::new();
      s.hash(&mut h);
      h.finish()
    };
    assert_eq!(hash_struct(&s_decl), hash_struct(&s_alpha));
    assert_eq!(hash_struct(&s_decl), hash_struct(&s_none));

    let make_enum = |decl: Option<Vec<&str>>| {
      let proto = crate::calcit::CalcitStructValue::from_values(
        Arc::new(CalcitStructDef {
          name: cirru_edn::EdnTag::new("Status"),
          definition_ref: Some(Arc::from("test.ffi/Status")),
          fields: Arc::new(vec![
            cirru_edn::EdnTag::new("alpha"),
            cirru_edn::EdnTag::new("middle"),
            cirru_edn::EdnTag::new("zebra"),
          ]),
          declaration_fields: decl.map(|names| Arc::new(names.into_iter().map(cirru_edn::EdnTag::new).collect())),
          field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 3]),
          field_defaults: Default::default(),
          generics: Arc::new(vec![]),
          where_bounds: Arc::new(vec![]),
          impls: vec![],
        }),
        vec![
          Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![
            CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::UInt32).to_calcit(),
          ]))),
          Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![]))),
          Calcit::List(Arc::new(crate::calcit::CalcitList::Vector(vec![
            CalcitTypeAnnotation::String.to_calcit(),
          ]))),
        ],
      );
      CalcitEnumDef::from_struct(proto).expect("valid Status enum")
    };
    let e_decl = make_enum(Some(vec!["zebra", "alpha", "middle"]));
    let e_alpha = make_enum(Some(vec!["alpha", "middle", "zebra"]));
    let e_none = make_enum(None);
    assert_eq!(e_decl, e_alpha);
    assert_eq!(e_decl, e_none);

    let c_decl = Calcit::EnumDef(Arc::new(e_decl));
    let c_alpha = Calcit::EnumDef(Arc::new(e_alpha));
    let c_none = Calcit::EnumDef(Arc::new(e_none));
    assert_eq!(c_decl, c_alpha);
    assert_eq!(c_decl, c_none);
    assert_eq!(c_decl.cmp(&c_alpha), Ordering::Equal);
    assert_eq!(c_decl.cmp(&c_none), Ordering::Equal);

    let hash_calcit = |c: &Calcit| {
      let mut h = DefaultHasher::new();
      c.hash(&mut h);
      h.finish()
    };
    assert_eq!(hash_calcit(&c_decl), hash_calcit(&c_alpha));
    assert_eq!(hash_calcit(&c_decl), hash_calcit(&c_none));
  }
}
