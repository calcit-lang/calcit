use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cirru_parser::Cirru;

use super::{
  FFI_INTERFACE_IR_VERSION, FfiEnumVariantIr, FfiFunctionSignatureIr, FfiInterfaceDiagnostic, FfiParameterIr, FfiStructFieldIr,
  FfiTypeDeclarationIr, FfiTypeIr, diagnostic,
};
use crate::calcit::{
  Calcit, CalcitEnumDef, CalcitNumericRefinement, CalcitStructDef, CalcitTypeAnnotation, CalcitUnionDef, SchemaKind,
};
use crate::data::cirru::code_to_calcit;
use crate::snapshot::{CodeEntry, Snapshot};

#[derive(Debug, Clone)]
pub(super) enum LocalTypeDeclaration {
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

pub(super) type LocalTypeDeclarations = BTreeMap<String, Vec<LocalTypeDeclaration>>;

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
        "E_FFI_IR_UNSUPPORTED_TYPE",
        format!(
          "FFI Interface IR v{FFI_INTERFACE_IR_VERSION} deliberately does not represent host-managed core capability `{capability}` at `{path}`."
        ),
        "Keep this capability boundary handwritten: wrap opaque native task/response tokens with `ffi:task` or `ffi:response` inside the Calcit adapter, and do not expose their representation to generated bindings.",
      ))),
      None => Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_DECLARATION",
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
        "E_FFI_IR_DECLARATION",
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
          "E_FFI_IR_UNSUPPORTED_TYPE",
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
        "E_FFI_IR_UNSUPPORTED_TYPE",
        "ReadableByteStream is only available at the Component boundary.",
        "Keep native and JavaScript FFI signatures on concrete Buffer values, or expose this definition through defwasm-export.",
      )));
    }
    if builtin == "StreamConsumeError" {
      if !arguments.is_empty() {
        return Err(Box::new(diagnostic(
          definition,
          path,
          "E_FFI_IR_UNSUPPORTED_TYPE",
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
        "E_FFI_IR_UNSUPPORTED_TYPE",
        format!("Option expects 1 type argument at `{path}`, but received {}.", converted.len()),
        "Use Option<T> with exactly one generator-safe item type.",
      ))),
      ("Result", _) => Err(Box::new(diagnostic(
        definition,
        path,
        "E_FFI_IR_UNSUPPORTED_TYPE",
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
      "E_FFI_IR_UNSUPPORTED_TYPE",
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
          "E_FFI_IR_UNSUPPORTED_TYPE",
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
    CalcitTypeAnnotation::TypeVar(name) if context.type_parameters.contains(name.as_ref()) => Ok(FfiTypeIr::TypeParameter {
      name: name.trim_start_matches('\'').to_owned(),
    }),
    CalcitTypeAnnotation::Dynamic => Err(Box::new(diagnostic(
      definition,
      path,
      "E_FFI_IR_UNSUPPORTED_TYPE",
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
      "E_FFI_IR_UNSUPPORTED_TYPE",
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

pub(super) fn convert_signature(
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
      "E_FFI_IR_UNSUPPORTED_TYPE",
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
      "E_FFI_IR_UNSUPPORTED_TYPE",
      "Macro-kind function schemas cannot be exported as runtime FFI calls.",
      "Use a runtime Fn schema for the raw FFI binding.",
    ));
  }
  if !signature.generics.is_empty() || !signature.where_bounds.is_empty() {
    diagnostics.push(diagnostic(
      definition,
      "logical_schema.generics",
      "E_FFI_IR_UNSUPPORTED_TYPE",
      format!("Generic and trait-bounded FFI call signatures are not part of Interface IR v{FFI_INTERFACE_IR_VERSION}."),
      "Expose a monomorphic raw binding and keep generic normalization in handwritten Calcit code.",
    ));
  }
  if signature.rest_type.is_some() {
    diagnostics.push(diagnostic(
      definition,
      "logical_schema.rest",
      "E_FFI_IR_UNSUPPORTED_TYPE",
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

pub(super) fn collect_local_type_declarations(snapshot: &Snapshot) -> LocalTypeDeclarations {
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

pub(super) fn convert_declaration(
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
          "E_FFI_IR_DECLARATION",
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
          "E_FFI_IR_DECLARATION",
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

pub(super) fn convert_reachable_declarations(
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
        "E_FFI_IR_DECLARATION",
        format!("Required declaration `{id}` disappeared while building Interface IR v{FFI_INTERFACE_IR_VERSION}."),
        "Keep the namespace-qualified local declaration in the same snapshot as its FFI signature.",
      ));
      continue;
    };
    let [source] = candidates.as_slice() else {
      diagnostics.push(diagnostic(
        owner_definition,
        format!("declarations.{id}"),
        "E_FFI_IR_DECLARATION",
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
