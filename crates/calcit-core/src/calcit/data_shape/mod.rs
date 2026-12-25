mod builder;
mod cache;
mod fingerprint;
#[cfg(test)]
mod tests;
mod validation;

use std::fmt;
use std::sync::Arc;

use cirru_edn::EdnTag;

use super::type_annotation::CalcitNumericRefinement;
use super::{Calcit, CalcitEnumDef, CalcitStructDef, CalcitTypeAnnotation};

pub(super) const DATA_SHAPE_ABI_VERSION: u16 = 3;
pub(super) const MAX_SHAPE_VALUE_DEPTH: usize = 1024;

pub(crate) use cache::{clear_local_field_write_shapes, field_write_shape, invalidate_field_write_shapes, program_registry_generation};

/// A closed, backend-neutral description of statically typed Calcit data.
///
/// The graph is compiler-owned and deliberately excludes Dynamic and other
/// open host values. Format-specific decoders and future typed diff/patch
/// executors consume this graph rather than resolving type expressions again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataShapeGraph {
  pub root: usize,
  pub nodes: Vec<DataShapeNode>,
  fingerprint: Arc<str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataShapeNode {
  /// An intentionally open value at a runtime data boundary. Closed EDN
  /// shapes never contain this node.
  Dynamic,
  Nil,
  Unit,
  Bool,
  Number,
  Numeric(CalcitNumericRefinement),
  String,
  Symbol,
  Tag,
  Buffer,
  CirruQuote,
  /// An opaque native `resource-v1` lease handle accepted only at runtime
  /// `decode-map-as` / field-write boundaries and rejected by Cirru EDN
  /// parsing and `encode-map-as`.
  FfiResource,
  /// A nominal `Option<T>` accepted from an ordinary runtime value. Missing
  /// struct fields become `Option :none`; present raw values become `Option :some value`.
  MapOption {
    nominal: Arc<CalcitEnumDef>,
    nominal_path: Option<(Arc<str>, Arc<str>)>,
    inner: usize,
  },
  List(usize),
  /// A fixed-length `Tuple`, stored at runtime as an ordinary list whose
  /// length and position types are checked.
  Tuple(Vec<usize>),
  Set(usize),
  Map {
    key: usize,
    value: usize,
  },
  Ref(usize),
  Struct {
    nominal: Arc<CalcitStructDef>,
    nominal_path: Option<(Arc<str>, Arc<str>)>,
    type_args: Arc<[Arc<CalcitTypeAnnotation>]>,
    fields: Vec<(EdnTag, usize)>,
  },
  Enum {
    nominal: Arc<CalcitEnumDef>,
    nominal_path: Option<(Arc<str>, Arc<str>)>,
    type_args: Arc<[Arc<CalcitTypeAnnotation>]>,
    variants: Vec<(EdnTag, Vec<usize>)>,
  },
  /// A `defunion`: the value is exactly one of the member shapes, chosen by
  /// its runtime kind. Members keep declaration order.
  Union {
    name: Arc<str>,
    nominal_path: Option<(Arc<str>, Arc<str>)>,
    members: Vec<usize>,
  },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataShapeError {
  message: String,
  hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DataShapeValueError {
  pub(crate) path: String,
  pub(crate) message: String,
}

impl DataShapeError {
  pub(super) fn new(message: impl Into<String>) -> Self {
    Self {
      message: message.into(),
      hint: None,
    }
  }

  pub(super) fn with_hint(mut self, hint: impl Into<String>) -> Self {
    self.hint = Some(hint.into());
    self
  }

  pub(super) fn with_path(mut self, path: &str) -> Self {
    if !path.is_empty() && !self.message.contains(" (at ") {
      self.message.push_str(&format!(" (at {path})"));
    }
    self
  }

  pub fn hint(&self) -> Option<&str> {
    self.hint.as_deref()
  }
}

impl fmt::Display for DataShapeError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.message)
  }
}

impl DataShapeValueError {
  pub(crate) fn at(path: impl Into<String>, message: impl Into<String>) -> Self {
    Self {
      path: path.into(),
      message: message.into(),
    }
  }
}

impl fmt::Display for DataShapeValueError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "data shape validation failed at {}: {}", self.path, self.message)
  }
}

pub(crate) fn tuple_length_mismatch(path: &str, expected: usize, actual: usize) -> DataShapeValueError {
  DataShapeValueError::at(path, format!("expected tuple of {expected} items, got {actual}"))
}

impl DataShapeGraph {
  pub fn build(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    Self::build_with_options(target, default_ns, false, false, false, false)
  }

  /// Builds a decoder shape for a runtime Calcit map. This intentionally
  /// permits explicit Dynamic leaves, native `FfiResource` handles, and lifts
  /// raw option fields.
  pub fn build_open(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    Self::build_with_options(target, default_ns, true, true, true, false)
  }

  /// Builds an encoder shape for `encode-map-as`. Permits explicit Dynamic
  /// leaves and `MapOption`, but rejects non-serializable `FfiResource` handles.
  pub fn build_for_encode(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    Self::build_with_options(target, default_ns, true, false, true, false)
  }

  /// Builds a closed data shape for typed Cirru EDN decoding (`try-parse-cirru-edn-as` / `parse-cirru-edn-as`).
  /// Enables schema-directed `MapOption` (retaining explicit nominal `Enum` decoding for legacy nested
  /// `Option<Option<T>>`) and rejects `Dynamic`, `FfiResource`, and mutable `Ref` (`atom`).
  pub fn build_for_edn_decode(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    let graph = Self::build_with_options(target, default_ns, false, false, true, true)?;
    graph.validate_edn_decode_representable()?;
    Ok(graph)
  }

  /// Builds a closed data shape for typed Cirru EDN formatting (`format-cirru-edn-as`).
  /// Rejects `Dynamic`, `FfiResource`, `Ref`, `Unit`, `Option<Option<T>>`, and nil-admitting `Option<T>`.
  pub fn build_for_edn_encode(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    let graph = Self::build_with_options(target, default_ns, false, false, true, false)?;
    graph.validate_edn_encode_representable()?;
    Ok(graph)
  }

  /// Builds a closed data shape for typed JSON codecs (`try-parse-json-as` / `format-json-as`).
  /// Rejects open/non-JSON types (`Dynamic`, `FfiResource`, `Unit`, `Symbol`, `Buffer`,
  /// `CirruQuote`, `Ref`), non-String/Tag map keys, `Option<Option<T>>`, and `Option<Nil>`.
  pub fn build_for_json(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    let graph = Self::build_with_options(target, default_ns, false, false, true, false)?;
    graph.validate_json_representable()?;
    Ok(graph)
  }

  /// Add deep field checks where the legacy scalar matcher is insufficient.
  /// None retains that matcher, not a proof of an arbitrary dynamic write.
  pub fn for_field_write(target: &CalcitTypeAnnotation, default_ns: &str) -> Option<Self> {
    cache::needs_deep_field_check(target)
      .then(|| Self::build_open(target, default_ns).ok())
      .flatten()
  }

  /// A snapshot of mutable contents cannot prove the contract of future writes.
  /// An explicitly open Ref<Dynamic> makes no claim about those contents.
  pub fn proves_dynamic_write(&self) -> bool {
    self.nodes.iter().all(|node| match node {
      DataShapeNode::Ref(inner) => matches!(self.nodes.get(*inner), Some(DataShapeNode::Dynamic)),
      _ => true,
    })
  }

  pub fn from_nodes(root: usize, nodes: Vec<DataShapeNode>) -> Result<Self, DataShapeError> {
    if nodes.get(root).is_none() {
      return Err(DataShapeError::new(format!("data shape root #{root} is out of bounds")));
    }
    for (node_id, node) in nodes.iter().enumerate() {
      for child in node.child_nodes() {
        if nodes.get(child).is_none() {
          return Err(DataShapeError::new(format!(
            "data shape node #{node_id} references missing child #{child}"
          )));
        }
      }
    }
    let fingerprint = Arc::from(fingerprint::shape_fingerprint(root, &nodes));
    Ok(Self { root, nodes, fingerprint })
  }

  pub fn fingerprint(&self) -> &str {
    &self.fingerprint
  }

  pub fn abi_version(&self) -> u16 {
    DATA_SHAPE_ABI_VERSION
  }

  pub fn into_calcit_handle(self) -> Calcit {
    Calcit::AnyRef(cirru_edn::EdnAnyRef::new(Arc::new(self)))
  }

  pub fn from_calcit_handle(value: &Calcit) -> Option<Arc<Self>> {
    let Calcit::AnyRef(reference) = value else {
      return None;
    };
    let guard = reference.0.read().ok()?;
    guard.as_any().downcast_ref::<Arc<Self>>().cloned()
  }

  pub(crate) fn nominal_paths(&self) -> Vec<(Arc<str>, Arc<str>)> {
    let mut paths = Vec::new();
    for node in &self.nodes {
      let (DataShapeNode::Struct { nominal_path: path, .. }
      | DataShapeNode::Enum { nominal_path: path, .. }
      | DataShapeNode::MapOption { nominal_path: path, .. }
      | DataShapeNode::Union { nominal_path: path, .. }) = node
      else {
        continue;
      };
      if let Some(path) = path
        && !paths.contains(path)
      {
        paths.push(path.clone());
      }
    }
    paths
  }
}

impl DataShapeNode {
  pub(super) fn child_nodes(&self) -> Vec<usize> {
    match self {
      Self::Dynamic => vec![],
      Self::List(inner) | Self::Set(inner) | Self::Ref(inner) => vec![*inner],
      Self::Tuple(items) => items.clone(),
      Self::MapOption { inner, .. } => vec![*inner],
      Self::Map { key, value } => vec![*key, *value],
      Self::Struct { fields, .. } => fields.iter().map(|(_, node)| *node).collect(),
      Self::Enum { variants, .. } => variants.iter().flat_map(|(_, payloads)| payloads.iter().copied()).collect(),
      Self::Union { members, .. } => members.clone(),
      _ => vec![],
    }
  }

  pub(crate) fn expected_kind(&self) -> &str {
    match self {
      Self::Dynamic => "dynamic",
      Self::Nil => "nil",
      Self::Unit => "&unit",
      Self::Bool => "bool",
      Self::Number => "number",
      Self::Numeric(kind) => kind.tag_name(),
      Self::String => "string",
      Self::Symbol => "symbol",
      Self::Tag => "tag",
      Self::Buffer => "buffer",
      Self::CirruQuote => "cirru-quote",
      Self::FfiResource => "ffi-resource",
      Self::MapOption { .. } => "Option",
      Self::List(_) => "list",
      Self::Tuple(_) => "tuple",
      Self::Set(_) => "set",
      Self::Map { .. } => "map",
      Self::Ref(_) => "ref",
      Self::Struct { .. } => "struct",
      Self::Enum { .. } => "enum",
      Self::Union { .. } => "union",
    }
  }
}
