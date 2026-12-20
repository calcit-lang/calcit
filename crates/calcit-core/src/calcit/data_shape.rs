use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use cirru_edn::EdnTag;
use md5::{Digest, Md5};

use super::type_annotation::{CalcitNumericRefinement, TypeBindings, validate_runtime_generic_where_bounds};
use super::{Calcit, CalcitEnumDef, CalcitStructDef, CalcitTypeAnnotation, CalcitUnionDef};
use crate::program;

const DATA_SHAPE_ABI_VERSION: u16 = 3;
const MAX_SHAPE_VALUE_DEPTH: usize = 1024;

const FIELD_WRITE_CACHE_ENTRIES: usize = 256;
const FIELD_WRITE_CACHE_NODES: usize = 16_384;
static FIELD_WRITE_GENERATION: AtomicUsize = AtomicUsize::new(0);

type FieldWriteKey = (usize, Option<Arc<str>>);
type FieldWriteEntry = (Weak<CalcitTypeAnnotation>, Arc<DataShapeGraph>);

#[derive(Default)]
struct FieldWriteCache {
  generation: usize,
  entries: HashMap<FieldWriteKey, FieldWriteEntry>,
  nodes: usize,
}

thread_local! {
  static FIELD_WRITE_CACHE: RefCell<FieldWriteCache> = RefCell::new(FieldWriteCache::default());
}

/// Invalidate every thread's derived shapes when the program registry changes.
/// Runtime/compiler ownership already serializes registry changes; the atomic
/// generation also prevents a previously populated worker cache from surviving reload.
pub(crate) fn invalidate_field_write_shapes() {
  FIELD_WRITE_GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Current registry generation; derived caches compare it to detect program changes.
pub(crate) fn program_registry_generation() -> usize {
  FIELD_WRITE_GENERATION.load(Ordering::Acquire)
}

/// Scoped type slots are thread-local and must not reuse another binding's graph.
pub(crate) fn clear_local_field_write_shapes() {
  FIELD_WRITE_CACHE.with(|cache| *cache.borrow_mut() = FieldWriteCache::default());
}

/// Cache successful shapes by the live annotation allocation and its source
/// scope. A name alone cannot distinguish applied or locally rebuilt schemas.
/// Failed builds are retried because unresolved definitions may become ready.
pub(crate) fn field_write_shape(definition: &CalcitStructDef, pos: usize) -> Option<Arc<DataShapeGraph>> {
  let target = definition.field_types.get(pos)?;
  if !needs_deep_field_check(target) {
    return None;
  }
  let generation = FIELD_WRITE_GENERATION.load(Ordering::Acquire);
  let key = (Arc::as_ptr(target) as usize, definition.definition_ref.clone());
  let cached = FIELD_WRITE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    if cache.generation != generation {
      *cache = FieldWriteCache {
        generation,
        ..Default::default()
      };
    }
    let hit = cache.entries.get(&key).and_then(|(annotation, shape)| {
      annotation
        .upgrade()
        .filter(|annotation| Arc::ptr_eq(annotation, target))
        .map(|_| shape.clone())
    });
    if hit.is_none()
      && let Some((_, stale)) = cache.entries.remove(&key)
    {
      cache.nodes = cache.nodes.saturating_sub(stale.nodes.len());
    }
    hit
  });
  if cached.is_some() {
    return cached;
  }
  let owner_ns = definition
    .definition_ref
    .as_deref()
    .and_then(|path| path.rsplit_once('/'))
    .map_or(super::CORE_NS, |(ns, _)| ns);
  // Resolution can evaluate definitions. Never retain a cache borrow across it.
  let shape = Arc::new(DataShapeGraph::for_field_write(target, owner_ns)?);
  FIELD_WRITE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    if FIELD_WRITE_GENERATION.load(Ordering::Acquire) == generation && cache.generation == generation {
      if cache.entries.len() >= FIELD_WRITE_CACHE_ENTRIES || cache.nodes.saturating_add(shape.nodes.len()) > FIELD_WRITE_CACHE_NODES {
        let mut reclaimed_nodes = 0;
        cache.entries.retain(|_, (annotation, old_shape)| {
          if annotation.strong_count() > 0 {
            true
          } else {
            reclaimed_nodes += old_shape.nodes.len();
            false
          }
        });
        cache.nodes = cache.nodes.saturating_sub(reclaimed_nodes);
      }
      if cache.entries.len() < FIELD_WRITE_CACHE_ENTRIES && cache.nodes.saturating_add(shape.nodes.len()) <= FIELD_WRITE_CACHE_NODES {
        cache.nodes += shape.nodes.len();
        cache.entries.insert(key, (Arc::downgrade(target), shape.clone()));
      }
    }
  });
  Some(shape)
}

fn needs_deep_field_check(target: &CalcitTypeAnnotation) -> bool {
  matches!(
    target,
    CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Tuple(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Ref(_, _)
      | CalcitTypeAnnotation::TypeRef(..)
      | CalcitTypeAnnotation::Struct(..)
      | CalcitTypeAnnotation::Enum(..)
      | CalcitTypeAnnotation::TypeSlot(_)
  )
}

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DataShapeValueError {
  pub(crate) path: String,
  pub(crate) message: String,
}

impl DataShapeError {
  fn new(message: impl Into<String>) -> Self {
    Self { message: message.into() }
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

struct GraphBuilder {
  nodes: Vec<Option<DataShapeNode>>,
  nominal_nodes: HashMap<String, usize>,
  resolving_aliases: HashSet<String>,
  alias_arguments: Vec<(usize, HashSet<String>, String)>,
  resolving_slots: HashSet<String>,
  allow_dynamic: bool,
  allow_ffi_resource: bool,
  use_map_option: bool,
}

impl DataShapeGraph {
  pub fn build(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    Self::build_with_options(target, default_ns, false, false, false)
  }

  /// Builds a decoder shape for a runtime Calcit map. This intentionally
  /// permits explicit Dynamic leaves, native `FfiResource` handles, and lifts
  /// raw option fields.
  pub fn build_open(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    Self::build_with_options(target, default_ns, true, true, true)
  }

  /// Builds an encoder shape for `encode-map-as`. Permits explicit Dynamic
  /// leaves and `MapOption`, but rejects non-serializable `FfiResource` handles.
  pub fn build_for_encode(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    Self::build_with_options(target, default_ns, true, false, true)
  }

  /// Builds a closed data shape for typed JSON codecs (`try-parse-json-as` / `format-json-as`).
  /// Rejects open/non-JSON types (`Dynamic`, `FfiResource`, `Unit`, `Symbol`, `Buffer`,
  /// `CirruQuote`, `Ref`), non-String/Tag map keys, `Option<Option<T>>`, and `Option<Nil>`.
  pub fn build_for_json(target: &CalcitTypeAnnotation, default_ns: &str) -> Result<Self, DataShapeError> {
    let graph = Self::build_with_options(target, default_ns, false, false, true)?;
    graph.validate_json_representable()?;
    Ok(graph)
  }

  fn validate_json_representable(&self) -> Result<(), DataShapeError> {
    for node in &self.nodes {
      match node {
        DataShapeNode::Dynamic => {
          return Err(DataShapeError::new("Dynamic is not supported by typed JSON codecs"));
        }
        DataShapeNode::Unit => {
          return Err(DataShapeError::new("Unit (&unit) cannot be represented in JSON"));
        }
        DataShapeNode::Symbol => {
          return Err(DataShapeError::new("Symbol cannot be represented in JSON"));
        }
        DataShapeNode::Buffer => {
          return Err(DataShapeError::new("Buffer cannot be represented in JSON"));
        }
        DataShapeNode::CirruQuote => {
          return Err(DataShapeError::new("CirruQuote cannot be represented in JSON"));
        }
        DataShapeNode::Ref(_) => {
          return Err(DataShapeError::new("Ref cannot be represented in JSON"));
        }
        DataShapeNode::FfiResource => {
          return Err(DataShapeError::new("FfiResource cannot be represented in JSON"));
        }
        DataShapeNode::Map { key, .. } => {
          let key_node = self.nodes.get(*key);
          if !matches!(key_node, Some(DataShapeNode::String | DataShapeNode::Tag)) {
            let got = key_node.map(DataShapeNode::expected_kind).unwrap_or("unknown");
            return Err(DataShapeError::new(format!("JSON object keys must be String or Tag, got {got}")));
          }
        }
        DataShapeNode::MapOption { inner, .. } => {
          if matches!(self.nodes.get(*inner), Some(DataShapeNode::Nil)) {
            return Err(DataShapeError::new(
              "Option<Nil> is not supported by typed JSON codecs because null is ambiguous between :none and :some nil",
            ));
          }
        }
        _ => {}
      }
    }
    Ok(())
  }

  /// Add deep field checks where the legacy scalar matcher is insufficient.
  /// None retains that matcher, not a proof of an arbitrary dynamic write.
  pub fn for_field_write(target: &CalcitTypeAnnotation, default_ns: &str) -> Option<Self> {
    needs_deep_field_check(target)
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

  fn build_with_options(
    target: &CalcitTypeAnnotation,
    default_ns: &str,
    allow_dynamic: bool,
    allow_ffi_resource: bool,
    use_map_option: bool,
  ) -> Result<Self, DataShapeError> {
    let mut builder = GraphBuilder {
      nodes: vec![],
      nominal_nodes: HashMap::new(),
      resolving_aliases: HashSet::new(),
      alias_arguments: Vec::new(),
      resolving_slots: HashSet::new(),
      allow_dynamic,
      allow_ffi_resource,
      use_map_option,
    };
    let root = builder.build_type(target, default_ns)?;
    let nodes = builder
      .nodes
      .into_iter()
      .enumerate()
      .map(|(idx, node)| node.ok_or_else(|| DataShapeError::new(format!("data shape node #{idx} was not completed"))))
      .collect::<Result<Vec<_>, _>>()?;
    Self::from_nodes(root, nodes)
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
    let fingerprint = Arc::from(shape_fingerprint(root, &nodes));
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

  pub(crate) fn validate_value(&self, value: &Calcit) -> Result<(), DataShapeValueError> {
    self.validate_node_value(self.root, value, "$", 0)
  }

  pub(crate) fn validate_node_value(
    &self,
    node_id: usize,
    value: &Calcit,
    path: &str,
    depth: usize,
  ) -> Result<(), DataShapeValueError> {
    if depth > MAX_SHAPE_VALUE_DEPTH {
      return Err(DataShapeValueError::at(
        path,
        format!("value nesting exceeds {MAX_SHAPE_VALUE_DEPTH}"),
      ));
    }
    let node = self
      .nodes
      .get(node_id)
      .ok_or_else(|| DataShapeValueError::at(path, format!("missing shape node #{node_id}")))?;

    match node {
      DataShapeNode::Nil if matches!(value, Calcit::Nil) => Ok(()),
      DataShapeNode::Unit if matches!(value, Calcit::Unit) => Ok(()),
      DataShapeNode::Bool if matches!(value, Calcit::Bool(_)) => Ok(()),
      DataShapeNode::Number if matches!(value, Calcit::Number(_)) => Ok(()),
      DataShapeNode::Numeric(kind) if matches!(value, Calcit::Number(number) if kind.accepts(*number)) => Ok(()),
      DataShapeNode::String if matches!(value, Calcit::Str(_)) => Ok(()),
      DataShapeNode::Symbol if matches!(value, Calcit::Symbol { .. }) => Ok(()),
      DataShapeNode::Tag if matches!(value, Calcit::Tag(_)) => Ok(()),
      DataShapeNode::Buffer if matches!(value, Calcit::Buffer(_)) => Ok(()),
      DataShapeNode::CirruQuote if matches!(value, Calcit::CirruQuote(_)) => Ok(()),
      DataShapeNode::FfiResource if super::type_annotation::is_native_ffi_resource_value(value) => Ok(()),
      DataShapeNode::Dynamic => Ok(()),
      DataShapeNode::MapOption { nominal, inner, .. } => match value {
        Calcit::Enum(enum_value)
          if enum_value
            .sum_type
            .as_ref()
            .is_some_and(|actual| Arc::ptr_eq(actual, nominal) || actual.same_nominal_definition(nominal)) =>
        {
          match (enum_value.tag.as_ref(), enum_value.extra.as_ref()) {
            (Calcit::Tag(tag), []) if tag.ref_str() == "none" => Ok(()),
            (Calcit::Tag(tag), [item]) if tag.ref_str() == "some" => self.validate_node_value(*inner, item, path, depth + 1),
            _ => Err(DataShapeValueError::at(path, "invalid Option value")),
          }
        }
        _ => Err(shape_kind_mismatch(path, "Option", value)),
      },
      DataShapeNode::List(inner) => {
        let Calcit::List(values) = value else {
          return Err(shape_kind_mismatch(path, "list", value));
        };
        for (idx, item) in values.iter().enumerate() {
          self.validate_node_value(*inner, item, &format!("{path}[{idx}]"), depth + 1)?;
        }
        Ok(())
      }
      DataShapeNode::Tuple(items) => {
        let Calcit::List(values) = value else {
          return Err(shape_kind_mismatch(path, "tuple", value));
        };
        if values.len() != items.len() {
          return Err(tuple_length_mismatch(path, items.len(), values.len()));
        }
        for (idx, (child, item)) in items.iter().zip(values.iter()).enumerate() {
          self.validate_node_value(*child, item, &format!("{path}[{idx}]"), depth + 1)?;
        }
        Ok(())
      }
      DataShapeNode::Set(inner) => {
        let Calcit::Set(values) = value else {
          return Err(shape_kind_mismatch(path, "set", value));
        };
        for item in values.iter() {
          self.validate_node_value(*inner, item, &format!("{path}.item"), depth + 1)?;
        }
        Ok(())
      }
      DataShapeNode::Map { key, value: value_node } => {
        let Calcit::Map(values) = value else {
          return Err(shape_kind_mismatch(path, "map", value));
        };
        for (item_key, item_value) in values.iter() {
          self.validate_node_value(*key, item_key, &format!("{path}.key"), depth + 1)?;
          self.validate_node_value(*value_node, item_value, &format!("{path}.value"), depth + 1)?;
        }
        Ok(())
      }
      DataShapeNode::Ref(inner) => {
        let Calcit::Ref(_, cell) = value else {
          return Err(shape_kind_mismatch(path, "ref", value));
        };
        let inner_value = cell
          .lock()
          .map_err(|_| DataShapeValueError::at(path, "cannot read poisoned ref"))?
          .clone();
        self.validate_node_value(*inner, &inner_value, &format!("{path}.value"), depth + 1)
      }
      DataShapeNode::Struct { nominal, fields, .. } => {
        let Calcit::Struct(struct_value) = value else {
          return Err(shape_kind_mismatch(path, &format!("struct :{}", nominal.name), value));
        };
        if !Arc::ptr_eq(&struct_value.struct_ref, nominal) && !struct_value.struct_ref.same_nominal_definition(nominal) {
          return Err(DataShapeValueError::at(
            path,
            format!("expected nominal struct :{}, got :{}", nominal.name, struct_value.struct_ref.name),
          ));
        }
        if struct_value.values.len() != fields.len() {
          return Err(DataShapeValueError::at(
            path,
            format!(
              "struct :{} expects {} value(s), got {}",
              nominal.name,
              fields.len(),
              struct_value.values.len()
            ),
          ));
        }
        for (idx, ((field, child), item)) in fields.iter().zip(struct_value.values.iter()).enumerate() {
          if struct_value.struct_ref.fields.get(idx) != Some(field) {
            return Err(DataShapeValueError::at(
              path,
              format!("struct :{} field #{idx} does not match :{field}", nominal.name),
            ));
          }
          self.validate_node_value(*child, item, &format!("{path}.{}", field.ref_str()), depth + 1)?;
        }
        Ok(())
      }
      DataShapeNode::Enum { nominal, variants, .. } => {
        let Calcit::Enum(enum_value) = value else {
          return Err(shape_kind_mismatch(path, &format!("enum :{}", nominal.name()), value));
        };
        let Some(actual_enum) = enum_value.sum_type.as_ref() else {
          return Err(DataShapeValueError::at(
            path,
            format!("expected nominal enum :{}, got anonymous enum", nominal.name()),
          ));
        };
        if !Arc::ptr_eq(actual_enum, nominal) && !actual_enum.same_nominal_definition(nominal) {
          return Err(DataShapeValueError::at(
            path,
            format!("expected nominal enum :{}, got :{}", nominal.name(), actual_enum.name()),
          ));
        }
        let Calcit::Tag(tag) = enum_value.tag.as_ref() else {
          return Err(DataShapeValueError::at(path, "enum variant is not a tag"));
        };
        let Some((_, payload_nodes)) = variants.iter().find(|(candidate, _)| candidate == tag) else {
          return Err(DataShapeValueError::at(
            path,
            format!("enum :{} has no variant :{tag}", nominal.name()),
          ));
        };
        if enum_value.extra.len() != payload_nodes.len() {
          return Err(DataShapeValueError::at(
            path,
            format!(
              "enum :{} variant :{tag} expects {} payload(s), got {}",
              nominal.name(),
              payload_nodes.len(),
              enum_value.extra.len()
            ),
          ));
        }
        for (idx, (child, item)) in payload_nodes.iter().zip(enum_value.extra.iter()).enumerate() {
          self.validate_node_value(*child, item, &format!("{path}.payload[{idx}]"), depth + 1)?;
        }
        Ok(())
      }
      DataShapeNode::Union { name, members, .. } => {
        let candidates = self.union_candidates(members, value, false);
        let mut first_error = None;
        for member in &candidates {
          match self.validate_node_value(*member, value, path, depth + 1) {
            Ok(()) => return Ok(()),
            Err(error) => {
              first_error.get_or_insert(error);
            }
          }
        }
        Err(first_error.unwrap_or_else(|| shape_kind_mismatch(path, &self.describe_union(name, members), value)))
      }
      _ => Err(shape_kind_mismatch(path, node.expected_kind(), value)),
    }
  }
}

impl DataShapeGraph {
  /// Members of a union whose runtime kind matches `value`, in declaration
  /// order. Member kinds are unique, so at most one member matches exactly.
  /// With `map_to_struct`, a runtime map also reaches struct members after
  /// that exact match, because `decode-map-as` builds structs from maps.
  pub(crate) fn union_candidates(&self, members: &[usize], value: &Calcit, map_to_struct: bool) -> Vec<usize> {
    let mut exact = vec![];
    let mut fallback = vec![];
    for member in members {
      let Some(node) = self.nodes.get(*member) else {
        continue;
      };
      if node.accepts_runtime_kind(value) {
        exact.push(*member);
      } else if map_to_struct && matches!(value, Calcit::Map(_)) && matches!(node, DataShapeNode::Struct { .. }) {
        fallback.push(*member);
      }
    }
    exact.extend(fallback);
    exact
  }

  /// `union :Name (number | list)` for decode errors.
  pub(crate) fn describe_union(&self, name: &str, members: &[usize]) -> String {
    let kinds = members
      .iter()
      .map(|member| match self.nodes.get(*member) {
        Some(DataShapeNode::Struct { nominal, .. }) => format!("struct :{}", nominal.name),
        Some(DataShapeNode::Enum { nominal, .. }) => format!("enum :{}", nominal.name()),
        Some(node) => node.expected_kind().to_owned(),
        None => format!("#{member}"),
      })
      .collect::<Vec<_>>()
      .join(" | ");
    format!("union :{name} ({kinds})")
  }
}

impl DataShapeNode {
  /// Shallow runtime-kind test used to select a union member. Nominal
  /// structs and enums compare their definitions.
  pub(crate) fn accepts_runtime_kind(&self, value: &Calcit) -> bool {
    match (self, value) {
      (Self::Number | Self::Numeric(_), Calcit::Number(_)) => true,
      (Self::Bool, Calcit::Bool(_)) => true,
      (Self::String, Calcit::Str(_)) => true,
      (Self::Symbol, Calcit::Symbol { .. }) => true,
      (Self::Tag, Calcit::Tag(_)) => true,
      (Self::Buffer, Calcit::Buffer(_)) => true,
      (Self::CirruQuote, Calcit::CirruQuote(_)) => true,
      (Self::FfiResource, value) if super::type_annotation::is_native_ffi_resource_value(value) => true,
      (Self::List(_) | Self::Tuple(_), Calcit::List(_)) => true,
      (Self::Set(_), Calcit::Set(_)) => true,
      (Self::Map { .. }, Calcit::Map(_)) => true,
      (Self::Ref(_), Calcit::Ref(..)) => true,
      (Self::Struct { nominal, .. }, Calcit::Struct(value)) => {
        Arc::ptr_eq(&value.struct_ref, nominal) || value.struct_ref.same_nominal_definition(nominal)
      }
      // `decode-map-as` builds an open shape where `Option T` is a `MapOption`;
      // a union member of that kind still matches an `Option` value.
      (Self::Enum { nominal, .. } | Self::MapOption { nominal, .. }, Calcit::Enum(value)) => value
        .sum_type
        .as_ref()
        .is_some_and(|actual| Arc::ptr_eq(actual, nominal) || actual.same_nominal_definition(nominal)),
      _ => false,
    }
  }

  fn child_nodes(&self) -> Vec<usize> {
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

pub(crate) fn tuple_length_mismatch(path: &str, expected: usize, actual: usize) -> DataShapeValueError {
  DataShapeValueError::at(path, format!("expected tuple of {expected} items, got {actual}"))
}

fn shape_kind_mismatch(path: &str, expected: &str, actual: &Calcit) -> DataShapeValueError {
  DataShapeValueError::at(
    path,
    format!("expected {expected}, got {}", crate::calcit::brief_type_of_value(actual)),
  )
}

impl GraphBuilder {
  fn push(&mut self, node: DataShapeNode) -> usize {
    let id = self.nodes.len();
    self.nodes.push(Some(node));
    id
  }

  fn build_type(&mut self, target: &CalcitTypeAnnotation, default_ns: &str) -> Result<usize, DataShapeError> {
    let address = std::ptr::from_ref(target) as usize;
    // Substitution preserves argument Arcs. An argument is evaluated in the
    // caller's alias context, not in the declaration that received it. This
    // permits finite F<F<T>> while still rejecting recursion in F's body.
    if let Some((_, context, caller_ns)) = self.alias_arguments.iter().rev().find(|(argument, _, _)| *argument == address) {
      let caller_ns = caller_ns.clone();
      let previous = std::mem::replace(&mut self.resolving_aliases, context.clone());
      let result = self.build_type_inner(target, &caller_ns);
      self.resolving_aliases = previous;
      return result;
    }
    self.build_type_inner(target, default_ns)
  }

  fn build_type_inner(&mut self, target: &CalcitTypeAnnotation, default_ns: &str) -> Result<usize, DataShapeError> {
    match target {
      CalcitTypeAnnotation::Never => Err(unsupported_type("inferred uninhabited payload has no decodable value")),
      CalcitTypeAnnotation::Nil => Ok(self.push(DataShapeNode::Nil)),
      CalcitTypeAnnotation::Unit => Ok(self.push(DataShapeNode::Unit)),
      CalcitTypeAnnotation::Bool => Ok(self.push(DataShapeNode::Bool)),
      CalcitTypeAnnotation::Number => Ok(self.push(DataShapeNode::Number)),
      CalcitTypeAnnotation::Numeric(kind) => Ok(self.push(DataShapeNode::Numeric(*kind))),
      CalcitTypeAnnotation::String => Ok(self.push(DataShapeNode::String)),
      CalcitTypeAnnotation::Symbol => Ok(self.push(DataShapeNode::Symbol)),
      CalcitTypeAnnotation::Tag => Ok(self.push(DataShapeNode::Tag)),
      CalcitTypeAnnotation::BufList(_) => Err(unsupported_type("BufList is mutable runtime storage")),
      CalcitTypeAnnotation::Buffer => Ok(self.push(DataShapeNode::Buffer)),
      CalcitTypeAnnotation::CirruQuote => Ok(self.push(DataShapeNode::CirruQuote)),
      CalcitTypeAnnotation::List(inner) => {
        let inner = self.build_type(inner, default_ns)?;
        Ok(self.push(DataShapeNode::List(inner)))
      }
      CalcitTypeAnnotation::Set(inner) => {
        let inner = self.build_type(inner, default_ns)?;
        Ok(self.push(DataShapeNode::Set(inner)))
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        let mut items = Vec::with_capacity(slots.len());
        for slot in slots.iter() {
          items.push(self.build_type(slot, default_ns)?);
        }
        Ok(self.push(DataShapeNode::Tuple(items)))
      }
      CalcitTypeAnnotation::Map(key, value) => {
        let key = self.build_type(key, default_ns)?;
        let value = self.build_type(value, default_ns)?;
        Ok(self.push(DataShapeNode::Map { key, value }))
      }
      CalcitTypeAnnotation::Ref(inner, _) => {
        let inner = self.build_type(inner, default_ns)?;
        Ok(self.push(DataShapeNode::Ref(inner)))
      }
      CalcitTypeAnnotation::Struct(nominal, args) => {
        let path = nominal
          .definition_ref
          .as_deref()
          .and_then(split_nominal_path)
          .or_else(|| infer_nominal_path(default_ns, nominal.name.ref_str()));
        self.build_struct(nominal.clone(), args, path, default_ns)
      }
      CalcitTypeAnnotation::Enum(nominal, args) if self.use_map_option && target.is_option_type() => {
        let Some(inner) = args.first() else {
          return Err(DataShapeError::new("Option requires one type argument"));
        };
        if inner.is_option_type() {
          return Err(DataShapeError::new("nested Option<Option<T>> is not supported by decode-map-as"));
        }
        let inner = self.build_type(inner, default_ns)?;
        if matches!(self.nodes.get(inner), Some(Some(DataShapeNode::MapOption { .. }))) {
          return Err(DataShapeError::new("nested Option<Option<T>> is not supported by decode-map-as"));
        }
        Ok(self.push(DataShapeNode::MapOption {
          nominal: nominal.clone(),
          nominal_path: Some((Arc::from(super::CORE_NS), Arc::from("Option"))),
          inner,
        }))
      }
      CalcitTypeAnnotation::Enum(nominal, args) => {
        let path = nominal
          .definition_ref()
          .map(AsRef::as_ref)
          .and_then(split_nominal_path)
          .or_else(|| infer_nominal_path(default_ns, nominal.name().ref_str()));
        self.build_enum(nominal.clone(), args, path, default_ns)
      }
      CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_) => Err(unsupported_type(
        "type-definition values are not closed application data; use the corresponding Struct or Enum instance type",
      )),
      CalcitTypeAnnotation::TypeRef(name, args) if self.use_map_option && target.is_option_type() => {
        let Some(inner) = args.first() else {
          return Err(DataShapeError::new("Option requires one type argument"));
        };
        let (ns, def) = qualify_type_ref(name, default_ns);
        if ns.as_ref() != super::CORE_NS || def.as_ref() != "Option" {
          return Err(DataShapeError::new("Option must resolve to calcit.core/Option"));
        }
        if inner.is_option_type() {
          return Err(DataShapeError::new("nested Option<Option<T>> is not supported by decode-map-as"));
        }
        let qualified = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), args.clone());
        let Some(nominal) = qualified.resolve_to_enum() else {
          return Err(DataShapeError::new("Option must resolve to calcit.core/Option"));
        };
        let inner = self.build_type(inner, default_ns)?;
        if matches!(self.nodes.get(inner), Some(Some(DataShapeNode::MapOption { .. }))) {
          return Err(DataShapeError::new("nested Option<Option<T>> is not supported by decode-map-as"));
        }
        Ok(self.push(DataShapeNode::MapOption {
          nominal: Arc::new(nominal),
          nominal_path: Some((ns, def)),
          inner,
        }))
      }
      CalcitTypeAnnotation::TypeRef(name, args) => self.build_named(name, args, default_ns),
      CalcitTypeAnnotation::TypeSlot(name) => match super::resolve_type_slot(name) {
        Some(resolved) => {
          let slot_key = name.to_string();
          if !self.resolving_slots.insert(slot_key.clone()) {
            return Err(DataShapeError::new(format!("recursive type slot `*{name}`")));
          }
          let result = self.build_type(&resolved, default_ns);
          self.resolving_slots.remove(&slot_key);
          result
        }
        None => Err(DataShapeError::new(format!("unbound type slot `*{name}`"))),
      },
      CalcitTypeAnnotation::Dynamic if self.allow_dynamic => Ok(self.push(DataShapeNode::Dynamic)),
      CalcitTypeAnnotation::Dynamic => Err(unsupported_type("Dynamic is forbidden in a closed data shape")),
      CalcitTypeAnnotation::TypeVar(name) => Err(unsupported_type(&format!("generic variable '{name} is not bound"))),
      CalcitTypeAnnotation::AssocType(base, assoc, args) => {
        let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
        if projected.as_ref() == target {
          Err(unsupported_type(&format!(
            "associated type `{}::{}` is not bound",
            base.to_brief_string(),
            assoc.ref_str()
          )))
        } else {
          self.build_type(&projected, default_ns)
        }
      }
      CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Fn(_) => Err(unsupported_type("function values are not closed data")),
      CalcitTypeAnnotation::Method => Err(unsupported_type("method selectors are not closed data")),
      CalcitTypeAnnotation::Macro(_) | CalcitTypeAnnotation::Syntax(_) => {
        Err(unsupported_type("compile-time macro syntax contracts are not application data"))
      }
      CalcitTypeAnnotation::TraitSet(_) | CalcitTypeAnnotation::DynTrait(_) => {
        Err(unsupported_type("trait constraints are not data shapes"))
      }
      CalcitTypeAnnotation::FfiResource if self.allow_ffi_resource => Ok(self.push(DataShapeNode::FfiResource)),
      CalcitTypeAnnotation::JsObject | CalcitTypeAnnotation::FfiResource => match target.host_target() {
        Some(crate::ffi_boundary::HostTarget::Js) => Err(unsupported_type("JsObject is an opaque host value")),
        Some(crate::ffi_boundary::HostTarget::Native) => {
          Err(unsupported_type("FfiResource is an opaque non-serializable native resource"))
        }
        Some(crate::ffi_boundary::HostTarget::Wasm) | None => unreachable!("host-target partition covers JsObject and FfiResource"),
      },
      CalcitTypeAnnotation::Any => Err(unsupported_type(
        "closed Any carries arbitrary typed payloads and cannot be decoded or encoded via DataShape",
      )),
      CalcitTypeAnnotation::Nullable(_) => Err(unsupported_type("JsNullish is an opaque JavaScript boundary value")),
      CalcitTypeAnnotation::Union(_)
      | CalcitTypeAnnotation::TraitDef(_)
      | CalcitTypeAnnotation::ImplDef(_)
      | CalcitTypeAnnotation::OpenFamily(_) => Err(unsupported_type(&format!("type `{}` has no data shape", target.to_brief_string()))),
      CalcitTypeAnnotation::Variadic(_) => Err(unsupported_type("Variadic is a function parameter constraint")),
    }
  }

  fn build_named(&mut self, name: &str, args: &[Arc<CalcitTypeAnnotation>], default_ns: &str) -> Result<usize, DataShapeError> {
    let (ns, def) = qualify_type_ref(name, default_ns);
    let qualified = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(args.to_vec()));
    if let Some(struct_def) = qualified.resolve_to_struct() {
      return self.build_struct(Arc::new(struct_def), args, Some((ns, def)), default_ns);
    }
    if let Some(enum_def) = qualified.resolve_to_enum() {
      return self.build_enum(Arc::new(enum_def), args, Some((ns, def)), default_ns);
    }
    if let Some(union_def) = qualified.resolve_to_union() {
      return self.build_union(union_def, ns, def);
    }

    let alias = if let Some(alias) = super::type_annotation::type_alias_declaration(&format!("{ns}/{def}")) {
      if alias.generics.len() != args.len() {
        return Err(DataShapeError::new(format!(
          "type alias `{ns}/{def}` expects {} type arguments, got {}",
          alias.generics.len(),
          args.len()
        )));
      }
      Some(alias.expand(&ns, args))
    } else {
      let schema = program::lookup_def_schema(&ns, &def);
      if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
        || matches!(schema.as_ref(), CalcitTypeAnnotation::TypeRef(schema_name, _) if schema_name.as_ref() == name)
      {
        None
      } else {
        if !args.is_empty() {
          return Err(DataShapeError::new(format!(
            "cannot apply generic arguments to type alias `{ns}/{def}`"
          )));
        }
        Some(schema)
      }
    };
    if let Some(alias) = alias {
      let alias_key = format!("{ns}/{def}");
      let argument_context = self.resolving_aliases.clone();
      if !self.resolving_aliases.insert(alias_key.clone()) {
        return Err(DataShapeError::new(format!(
          "recursive type alias `{alias_key}`; recursive data must use a nominal struct or enum"
        )));
      }
      let argument_base = self.alias_arguments.len();
      self.alias_arguments.extend(
        args
          .iter()
          .map(|arg| (Arc::as_ptr(arg) as usize, argument_context.clone(), default_ns.to_owned())),
      );
      let result = self.build_type(alias.as_ref(), &ns);
      self.alias_arguments.truncate(argument_base);
      self.resolving_aliases.remove(&alias_key);
      return result;
    }

    Err(DataShapeError::new(format!("cannot resolve named type `{ns}/{def}`")))
  }

  /// A union shape lists one node per checked member (nested unions are
  /// already flattened). Named members resolve through their own definition
  /// path; checked annotations already qualify short references and retain type arguments.
  fn build_union(&mut self, union_def: Arc<CalcitUnionDef>, ns: Arc<str>, def: Arc<str>) -> Result<usize, DataShapeError> {
    let key = format!("union:{ns}/{def}");
    if let Some(existing) = self.nominal_nodes.get(&key) {
      return Ok(*existing);
    }
    let members = union_def
      .checked_members()
      .map_err(|message| DataShapeError::new(format!("cannot derive `{ns}/{def}`: {message}")))?;
    let node_id = self.nodes.len();
    self.nodes.push(None);
    self.nominal_nodes.insert(key, node_id);
    let mut member_nodes = Vec::with_capacity(members.len());
    for member in members {
      let member_node = self.build_type(member.annotation.as_ref(), &ns)?;
      member_nodes.push(member_node);
    }
    self.nodes[node_id] = Some(DataShapeNode::Union {
      name: Arc::from(union_def.name.ref_str()),
      nominal_path: Some((ns, def)),
      members: member_nodes,
    });
    Ok(node_id)
  }

  fn build_struct(
    &mut self,
    nominal: Arc<CalcitStructDef>,
    args: &[Arc<CalcitTypeAnnotation>],
    nominal_path: Option<(Arc<str>, Arc<str>)>,
    default_ns: &str,
  ) -> Result<usize, DataShapeError> {
    if nominal.definition_ref.as_deref() == Some("calcit.core/JsCallable")
      || nominal_path
        .as_ref()
        .is_some_and(|(ns, def)| ns.as_ref() == super::CORE_NS && def.as_ref() == "JsCallable")
    {
      return Err(unsupported_type(
        "JsCallable is an opaque JavaScript callable handle; validate a JS function with `js-callable` at the `:js-ffi` boundary",
      ));
    }
    if nominal.definition_ref.as_deref() == Some("calcit.core/JsValue")
      || nominal_path
        .as_ref()
        .is_some_and(|(ns, def)| ns.as_ref() == super::CORE_NS && def.as_ref() == "JsValue")
    {
      return Err(unsupported_type(
        "JsValue is an opaque JavaScript host value; narrow it with `js-value:as-*` or `js-value:nullish?` at the `:js-ffi` boundary",
      ));
    }
    if nominal.definition_ref.as_deref() == Some("calcit.core/NativeAsyncCapability")
      || nominal_path
        .as_ref()
        .is_some_and(|(ns, def)| ns.as_ref() == super::CORE_NS && def.as_ref() == "NativeAsyncCapability")
    {
      return Err(unsupported_type(
        "NativeAsyncCapability is an opaque native async host capability handle and cannot be decoded or serialized",
      ));
    }
    validate_generic_application(&nominal.name.to_string(), &nominal.generics, args)?;
    if nominal.fields.len() != nominal.field_types.len() {
      return Err(DataShapeError::new(format!(
        "cannot derive `{}`: {} fields but {} field types",
        nominal.name,
        nominal.fields.len(),
        nominal.field_types.len()
      )));
    }
    let owner_ns = nominal_path.as_ref().map(|(ns, _)| ns.as_ref()).unwrap_or(default_ns);
    for arg in args.iter() {
      self.build_type(arg, default_ns)?;
    }
    let bindings = generic_bindings(&nominal.generics, args);
    validate_runtime_generic_where_bounds(&bindings, nominal.where_bounds.as_ref())
      .map_err(|message| DataShapeError::new(format!("cannot derive `{}`: {message}", nominal.name)))?;
    let key = nominal_key("struct", &nominal.name, args, nominal_path.as_ref(), owner_ns, default_ns);
    if let Some(existing) = self.nominal_nodes.get(&key) {
      return Ok(*existing);
    }
    let node_id = self.nodes.len();
    self.nodes.push(None);
    self.nominal_nodes.insert(key, node_id);

    let argument_base = self.push_argument_contexts(args, default_ns);
    let mut fields = Vec::with_capacity(nominal.fields.len());
    for (field, field_type) in nominal.fields.iter().zip(nominal.field_types.iter()) {
      let resolved = field_type.substitute_type_vars(&bindings);
      let field_node = match self.build_type(resolved.as_ref(), owner_ns) {
        Ok(node) => node,
        Err(err) => {
          self.alias_arguments.truncate(argument_base);
          return Err(err);
        }
      };
      fields.push((field.clone(), field_node));
    }
    self.alias_arguments.truncate(argument_base);
    self.nodes[node_id] = Some(DataShapeNode::Struct {
      nominal,
      nominal_path,
      type_args: Arc::from(args),
      fields,
    });
    Ok(node_id)
  }

  fn build_enum(
    &mut self,
    nominal: Arc<CalcitEnumDef>,
    args: &[Arc<CalcitTypeAnnotation>],
    nominal_path: Option<(Arc<str>, Arc<str>)>,
    default_ns: &str,
  ) -> Result<usize, DataShapeError> {
    validate_generic_application(&nominal.name().to_string(), nominal.generics(), args)?;
    let owner_ns = nominal_path.as_ref().map(|(ns, _)| ns.as_ref()).unwrap_or(default_ns);
    for arg in args.iter() {
      self.build_type(arg, default_ns)?;
    }
    let bindings = generic_bindings(nominal.generics(), args);
    validate_runtime_generic_where_bounds(&bindings, nominal.where_bounds())
      .map_err(|message| DataShapeError::new(format!("cannot derive `{}`: {message}", nominal.name())))?;
    let key = nominal_key("enum", nominal.name(), args, nominal_path.as_ref(), owner_ns, default_ns);
    if let Some(existing) = self.nominal_nodes.get(&key) {
      return Ok(*existing);
    }
    let node_id = self.nodes.len();
    self.nodes.push(None);
    self.nominal_nodes.insert(key, node_id);

    let argument_base = self.push_argument_contexts(args, default_ns);
    let mut variants = Vec::with_capacity(nominal.variants().len());
    for variant in nominal.variants() {
      let mut payloads = Vec::with_capacity(variant.payload_types().len());
      for payload_type in variant.payload_types() {
        let resolved = payload_type.substitute_type_vars(&bindings);
        match self.build_type(resolved.as_ref(), owner_ns) {
          Ok(node) => payloads.push(node),
          Err(err) => {
            self.alias_arguments.truncate(argument_base);
            return Err(err);
          }
        }
      }
      variants.push((variant.tag.clone(), payloads));
    }
    self.alias_arguments.truncate(argument_base);
    self.nodes[node_id] = Some(DataShapeNode::Enum {
      nominal,
      nominal_path,
      type_args: Arc::from(args),
      variants,
    });
    Ok(node_id)
  }

  /// Record caller namespace and alias context for forwarded generic arguments
  /// that do not already carry provenance from an enclosing alias expansion.
  fn push_argument_contexts(&mut self, args: &[Arc<CalcitTypeAnnotation>], default_ns: &str) -> usize {
    let argument_base = self.alias_arguments.len();
    let argument_context = self.resolving_aliases.clone();
    for arg in args {
      let ptr = Arc::as_ptr(arg) as usize;
      if !self.alias_arguments.iter().any(|(existing, _, _)| *existing == ptr) {
        self.alias_arguments.push((ptr, argument_context.clone(), default_ns.to_owned()));
      }
    }
    argument_base
  }
}

fn validate_generic_application(name: &str, generics: &[Arc<str>], args: &[Arc<CalcitTypeAnnotation>]) -> Result<(), DataShapeError> {
  if generics.len() != args.len() {
    return Err(DataShapeError::new(format!(
      "expected {} generic argument(s) for `{name}`, got {}",
      generics.len(),
      args.len()
    )));
  }
  Ok(())
}

fn generic_bindings(generics: &[Arc<str>], args: &[Arc<CalcitTypeAnnotation>]) -> TypeBindings {
  generics.iter().cloned().zip(args.iter().cloned()).collect()
}

/// Qualify a type name through the namespace's imports, so `:as` aliases,
/// `:refer` names and full paths reach the same nominal declaration.
fn qualify_type_ref(name: &str, default_ns: &str) -> (Arc<str>, Arc<str>) {
  program::resolve_type_name_in_ns(default_ns, name).unwrap_or_else(|| {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    (Arc::from(super::CORE_NS), Arc::from(stripped))
  })
}

fn infer_nominal_path(default_ns: &str, name: &str) -> Option<(Arc<str>, Arc<str>)> {
  if program::has_def_code(default_ns, name) {
    Some((Arc::from(default_ns), Arc::from(name)))
  } else if program::has_def_code(super::CORE_NS, name) {
    Some((Arc::from(super::CORE_NS), Arc::from(name)))
  } else {
    None
  }
}

fn split_nominal_path(path: &str) -> Option<(Arc<str>, Arc<str>)> {
  path
    .rsplit_once('/')
    .map(|(namespace, definition)| (Arc::from(namespace), Arc::from(definition)))
}

fn render_type_arg_key(ty: &CalcitTypeAnnotation, default_ns: &str) -> String {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let (ns, def) = qualify_type_ref(name, default_ns);
      if args.is_empty() {
        format!("{ns}/{def}")
      } else {
        let inner = args
          .iter()
          .map(|arg| render_type_arg_key(arg, default_ns))
          .collect::<Vec<_>>()
          .join(",");
        format!("{ns}/{def}<{inner}>")
      }
    }
    CalcitTypeAnnotation::List(inner) => format!("List<{}>", render_type_arg_key(inner, default_ns)),
    CalcitTypeAnnotation::Set(inner) => format!("Set<{}>", render_type_arg_key(inner, default_ns)),
    CalcitTypeAnnotation::Tuple(items) => {
      let inner = items
        .iter()
        .map(|item| render_type_arg_key(item, default_ns))
        .collect::<Vec<_>>()
        .join(",");
      format!("Tuple<{inner}>")
    }
    CalcitTypeAnnotation::Map(k, v) => {
      format!("Map<{},{}>", render_type_arg_key(k, default_ns), render_type_arg_key(v, default_ns))
    }
    CalcitTypeAnnotation::Ref(inner, _) => format!("Ref<{}>", render_type_arg_key(inner, default_ns)),
    _ => ty.to_brief_string(),
  }
}

fn nominal_key(
  kind: &str,
  name: &EdnTag,
  args: &[Arc<CalcitTypeAnnotation>],
  path: Option<&(Arc<str>, Arc<str>)>,
  owner_ns: &str,
  arg_ns: &str,
) -> String {
  let identity = path
    .map(|(ns, def)| format!("{ns}/{def}"))
    .unwrap_or_else(|| format!("{owner_ns}/{}", name.ref_str()));
  let rendered_args = args
    .iter()
    .map(|arg| render_type_arg_key(arg, arg_ns))
    .collect::<Vec<_>>()
    .join(",");
  format!("{kind}:{identity}<{rendered_args}>")
}

fn unsupported_type(reason: &str) -> DataShapeError {
  DataShapeError::new(format!("cannot derive a closed data shape: {reason}"))
}

fn shape_fingerprint(root: usize, nodes: &[DataShapeNode]) -> String {
  let mut hasher = Md5::new();
  hasher.update(format!("calcit-data-shape-v{DATA_SHAPE_ABI_VERSION};root={root};").as_bytes());
  for (node_id, node) in nodes.iter().enumerate() {
    hasher.update(format!("#{node_id}:").as_bytes());
    match node {
      DataShapeNode::Dynamic => hasher.update(b"dynamic;"),
      DataShapeNode::Nil => hasher.update(b"nil;"),
      DataShapeNode::Unit => hasher.update(b"unit;"),
      DataShapeNode::Bool => hasher.update(b"bool;"),
      DataShapeNode::Number => hasher.update(b"number;"),
      DataShapeNode::Numeric(kind) => hasher.update(format!("numeric:{};", kind.tag_name()).as_bytes()),
      DataShapeNode::String => hasher.update(b"string;"),
      DataShapeNode::Symbol => hasher.update(b"symbol;"),
      DataShapeNode::Tag => hasher.update(b"tag;"),
      DataShapeNode::Buffer => hasher.update(b"buffer;"),
      DataShapeNode::CirruQuote => hasher.update(b"cirru-quote;"),
      DataShapeNode::FfiResource => hasher.update(b"ffi-resource;"),
      DataShapeNode::MapOption {
        nominal,
        nominal_path,
        inner,
      } => {
        update_nominal_fingerprint(&mut hasher, "map-option", nominal.name().ref_str(), nominal_path.as_ref(), &[]);
        hasher.update(format!("inner:{inner};").as_bytes());
      }
      DataShapeNode::List(inner) => hasher.update(format!("list:{inner};").as_bytes()),
      DataShapeNode::Tuple(items) => {
        let items = items.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        hasher.update(format!("tuple:{items};").as_bytes())
      }
      DataShapeNode::Set(inner) => hasher.update(format!("set:{inner};").as_bytes()),
      DataShapeNode::Map { key, value } => hasher.update(format!("map:{key}:{value};").as_bytes()),
      DataShapeNode::Ref(inner) => hasher.update(format!("ref:{inner};").as_bytes()),
      DataShapeNode::Struct {
        nominal,
        nominal_path,
        type_args,
        fields,
      } => {
        update_nominal_fingerprint(&mut hasher, "struct", nominal.name.ref_str(), nominal_path.as_ref(), type_args);
        for (idx, (field, child)) in fields.iter().enumerate() {
          hasher.update(format!("field:{}:{child}", field.ref_str()).as_bytes());
          if let Some(default_val) = nominal.field_default(idx) {
            hasher.update(format!("={default_val}").as_bytes());
          }
          hasher.update(b";");
        }
      }
      DataShapeNode::Enum {
        nominal,
        nominal_path,
        type_args,
        variants,
      } => {
        update_nominal_fingerprint(&mut hasher, "enum", nominal.name().ref_str(), nominal_path.as_ref(), type_args);
        for (variant, payloads) in variants {
          hasher.update(format!("variant:{}:", variant.ref_str()).as_bytes());
          for child in payloads {
            hasher.update(format!("{child},").as_bytes());
          }
          hasher.update(b";");
        }
      }
      DataShapeNode::Union {
        name,
        nominal_path,
        members,
      } => {
        update_nominal_fingerprint(&mut hasher, "union", name, nominal_path.as_ref(), &[]);
        for child in members {
          hasher.update(format!("member:{child};").as_bytes());
        }
      }
    }
  }
  hex::encode(hasher.finalize())
}

fn update_nominal_fingerprint(
  hasher: &mut Md5,
  kind: &str,
  fallback_name: &str,
  nominal_path: Option<&(Arc<str>, Arc<str>)>,
  type_args: &[Arc<CalcitTypeAnnotation>],
) {
  let identity = nominal_path
    .map(|(ns, def)| format!("{ns}/{def}"))
    .unwrap_or_else(|| format!("?/{fallback_name}"));
  hasher.update(format!("{kind}:{identity}<").as_bytes());
  for arg in type_args {
    hasher.update(arg.to_brief_string().as_bytes());
    hasher.update(b",");
  }
  hasher.update(b">;");
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitEnumValue, CalcitGenericBound, CalcitImpl, CalcitList, CalcitStructValue, CalcitTrait};

  #[test]
  fn nominal_paths_include_union_targets() {
    // A union of builtin members has no struct/enum node, so the union itself
    // must be reported for compiled decoders to be invalidated on reload.
    let graph = DataShapeGraph::from_nodes(
      0,
      vec![
        DataShapeNode::Union {
          name: Arc::from("Scale"),
          nominal_path: Some((Arc::from("tests.shape-union"), Arc::from("Scale"))),
          members: vec![1, 2],
        },
        DataShapeNode::Number,
        DataShapeNode::List(1),
      ],
    )
    .expect("union graph");
    assert_eq!(graph.nominal_paths(), vec![(Arc::from("tests.shape-union"), Arc::from("Scale"))]);
  }

  #[test]
  fn field_write_cache_reuses_live_annotations_and_invalidates_on_reload() {
    let _guard = program::lock_program_test_state();
    let mut definition = CalcitStructDef::from_fields(EdnTag::new("CacheBox"), vec![EdnTag::new("items")])
      .with_definition_ref("tests.shape-cache", "CacheBox");
    definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))]);
    let first = field_write_shape(&definition, 0).expect("list shape");
    let second = field_write_shape(&definition, 0).expect("cached list shape");
    assert!(Arc::ptr_eq(&first, &second), "cloned definitions share immutable annotations");

    let mut different = definition.clone();
    different.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)))]);
    let changed = field_write_shape(&different, 0).expect("different same-named schema");
    assert_ne!(first.fingerprint(), changed.fingerprint());
    program::clear_runtime_caches_for_changes(&crate::snapshot::ChangesDict::default(), false).unwrap();
    let reloaded = field_write_shape(&definition, 0).expect("reloaded shape");
    assert!(!Arc::ptr_eq(&first, &reloaded), "retained values cannot reuse a pre-reload graph");
    assert_eq!(first.fingerprint(), reloaded.fingerprint());

    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (reload_tx, reload_rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
      scope.spawn(move || {
        let before = field_write_shape(&definition, 0).unwrap();
        ready_tx.send(()).unwrap();
        reload_rx.recv().unwrap();
        let after = field_write_shape(&definition, 0).unwrap();
        assert!(!Arc::ptr_eq(&before, &after), "worker cache must also observe reload");
      });
      ready_rx.recv().unwrap();
      program::clear_runtime_caches_for_changes(&crate::snapshot::ChangesDict::default(), false).unwrap();
      reload_tx.send(()).unwrap();
    });
  }

  #[test]
  fn field_write_cache_retries_unresolved_types_and_tracks_replaced_nominals() {
    let _guard = program::lock_program_test_state();
    let mut parent = CalcitStructDef::from_fields(EdnTag::new("CacheParent"), vec![EdnTag::new("item")]);
    parent.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("tests.shape-cache/Child"),
      Arc::new(vec![]),
    ))]);
    assert!(field_write_shape(&parent, 0).is_none());
    let mut child = CalcitStructDef::from_fields(EdnTag::new("Child"), vec![EdnTag::new("value")]);
    child.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]);
    program::write_runtime_ready("tests.shape-cache", "Child", Calcit::StructDef(Arc::new(child.clone()))).unwrap();
    let number = field_write_shape(&parent, 0).expect("newly resolved nominal");
    child.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
    program::write_runtime_ready("tests.shape-cache", "Child", Calcit::StructDef(Arc::new(child))).unwrap();
    let string = field_write_shape(&parent, 0).expect("replaced nested nominal");
    assert_ne!(number.fingerprint(), string.fingerprint());
  }

  #[test]
  fn field_write_cache_tracks_entry_type_slots_and_bounds_retention() {
    let _guard = program::lock_program_test_state();
    clear_local_field_write_shapes();
    crate::calcit::clear_type_slots();
    let name: Arc<str> = Arc::from("field-write-cache-slot");
    let mut definition = CalcitStructDef::from_fields(EdnTag::new("SlotBox"), vec![EdnTag::new("item")]);
    definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeSlot(name.clone()))]);
    crate::calcit::install_entry_type_slots(HashMap::from([(name.clone(), Arc::new(CalcitTypeAnnotation::Number))]));
    let number = field_write_shape(&definition, 0).expect("number slot");
    crate::calcit::install_entry_type_slots(HashMap::from([(name.clone(), Arc::new(CalcitTypeAnnotation::String))]));
    let string = field_write_shape(&definition, 0).expect("string slot");
    crate::calcit::install_entry_type_slots(HashMap::from([(name, Arc::new(CalcitTypeAnnotation::Number))]));
    let restored = field_write_shape(&definition, 0).expect("restored number slot");
    crate::calcit::clear_type_slots();
    assert_ne!(number.fingerprint(), string.fingerprint());
    assert_eq!(number.fingerprint(), restored.fingerprint());
    assert!(field_write_shape(&definition, 0).is_none());

    let definitions = (0..FIELD_WRITE_CACHE_ENTRIES + 1)
      .map(|_| {
        let mut definition = definition.clone();
        definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))]);
        assert!(field_write_shape(&definition, 0).is_some());
        definition
      })
      .collect::<Vec<_>>();
    FIELD_WRITE_CACHE.with(|cache| {
      let cache = cache.borrow();
      assert_eq!(cache.entries.len(), FIELD_WRITE_CACHE_ENTRIES);
      assert!(cache.nodes <= FIELD_WRITE_CACHE_NODES);
    });
    let uncached = definitions.last().unwrap();
    assert!(!Arc::ptr_eq(
      &field_write_shape(uncached, 0).unwrap(),
      &field_write_shape(uncached, 0).unwrap()
    ));
    clear_local_field_write_shapes();
    FIELD_WRITE_CACHE.with(|cache| {
      let mut cache = cache.borrow_mut();
      cache.generation = FIELD_WRITE_GENERATION.load(Ordering::Acquire);
      cache.nodes = FIELD_WRITE_CACHE_NODES;
    });
    assert!(field_write_shape(uncached, 0).is_some(), "node budget does not disable validation");
    FIELD_WRITE_CACHE.with(|cache| assert!(cache.borrow().entries.is_empty()));
    clear_local_field_write_shapes();
  }

  #[test]
  fn field_write_cache_reclaims_expired_annotations_before_admission() {
    let _guard = program::lock_program_test_state();
    clear_local_field_write_shapes();
    let definitions = (0..FIELD_WRITE_CACHE_ENTRIES)
      .map(|_| {
        let mut definition = CalcitStructDef::from_fields(EdnTag::new("Temporary"), vec![EdnTag::new("items")]);
        definition.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))]);
        assert!(field_write_shape(&definition, 0).is_some());
        definition
      })
      .collect::<Vec<_>>();
    let retained = definitions[0].clone();
    let retained_shape = field_write_shape(&retained, 0).unwrap();
    drop(definitions);
    FIELD_WRITE_CACHE.with(|cache| assert_eq!(cache.borrow().entries.len(), FIELD_WRITE_CACHE_ENTRIES));

    let mut fresh = retained.clone();
    fresh.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)))]);
    let shape = field_write_shape(&fresh, 0).unwrap();
    assert!(Arc::ptr_eq(&shape, &field_write_shape(&fresh, 0).unwrap()));
    assert!(Arc::ptr_eq(&retained_shape, &field_write_shape(&retained, 0).unwrap()));
    FIELD_WRITE_CACHE.with(|cache| {
      let cache = cache.borrow();
      assert_eq!(cache.entries.len(), 2, "only live definitions should remain");
      assert_eq!(cache.nodes, retained_shape.nodes.len() + shape.nodes.len());
    });
    clear_local_field_write_shapes();
  }

  fn phantom_box() -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("PhantomBox"),
      fields: Arc::new(vec![]),
      declaration_fields: None,
      field_types: Arc::new(vec![]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    })
  }

  #[test]
  fn fingerprint_includes_nominal_type_arguments_even_when_fields_do_not() {
    let nominal = phantom_box();
    let number = DataShapeGraph::build(
      &CalcitTypeAnnotation::Struct(nominal.clone(), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)])),
      "tests.shape",
    )
    .expect("number shape");
    let string = DataShapeGraph::build(
      &CalcitTypeAnnotation::Struct(nominal, Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)])),
      "tests.shape",
    )
    .expect("string shape");

    assert_ne!(number.fingerprint(), string.fingerprint());
  }

  #[test]
  fn rejects_invalid_child_references() {
    let error = DataShapeGraph::from_nodes(0, vec![DataShapeNode::List(1)]).expect_err("missing child must fail");
    assert!(error.to_string().contains("missing child #1"));
  }

  #[test]
  fn rejects_dynamic_and_incomplete_generic_types() {
    let dynamic = DataShapeGraph::build(&CalcitTypeAnnotation::Dynamic, "tests.shape").expect_err("dynamic must fail");
    assert!(dynamic.to_string().contains("Dynamic is forbidden"));

    let generic = Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Box"),
      fields: Arc::new(vec![EdnTag::new("value")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(Vec::<CalcitGenericBound>::new()),
      impls: vec![],
    });
    let incomplete = DataShapeGraph::build(&CalcitTypeAnnotation::Struct(generic, Arc::new(vec![])), "tests.shape")
      .expect_err("missing generic argument must fail");
    assert!(incomplete.to_string().contains("expected 1 generic argument"));
  }

  #[test]
  fn rejects_recursive_type_slots() {
    crate::calcit::clear_type_slots();
    let name: Arc<str> = Arc::from("data-shape-recursive-slot");
    crate::calcit::install_entry_type_slots(HashMap::from([(
      name.clone(),
      Arc::new(CalcitTypeAnnotation::TypeSlot(name.clone())),
    )]));
    let error = DataShapeGraph::build(&CalcitTypeAnnotation::TypeSlot(name), "tests.shape")
      .expect_err("recursive slot must fail without overflowing the stack");
    crate::calcit::clear_type_slots();

    assert!(error.to_string().contains("recursive type slot"), "unexpected error: {error}");
  }

  #[test]
  fn rejects_structurally_equal_but_distinct_nominal_declarations() {
    let nominal = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Point"), vec![]));
    let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Struct(nominal, Arc::new(vec![])), "tests.shape").expect("point shape");
    let impostor = Arc::new(CalcitStructDef::from_fields(EdnTag::new("Point"), vec![]));
    let struct_value = Calcit::Struct(CalcitStructValue::from_values(impostor, vec![]));

    let error = shape
      .validate_value(&struct_value)
      .expect_err("distinct struct declaration must fail");
    assert!(error.message.contains("expected nominal struct"), "unexpected error: {error}");

    let enum_prototype = || {
      CalcitStructValue::from_values(
        Arc::new(CalcitStructDef::from_fields(EdnTag::new("Outcome"), vec![EdnTag::new("none")])),
        vec![Calcit::List(Arc::new(CalcitList::default()))],
      )
    };
    let nominal = Arc::new(CalcitEnumDef::from_struct(enum_prototype()).expect("outcome enum"));
    let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Enum(nominal, Arc::new(vec![])), "tests.shape").expect("outcome shape");
    let impostor = Arc::new(CalcitEnumDef::from_struct(enum_prototype()).expect("impostor outcome enum"));
    let enum_value = Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::Tag(EdnTag::new("none"))),
      extra: vec![].into(),
      sum_type: Some(impostor),
    });

    let error = shape.validate_value(&enum_value).expect_err("distinct enum declaration must fail");
    assert!(error.message.contains("expected nominal enum"), "unexpected error: {error}");
  }

  #[test]
  fn qualified_nominal_shapes_accept_clones_but_reject_stale_schema_reloads() {
    let nominal = Arc::new(CalcitStructDef::from_fields(EdnTag::new("User"), vec![]).with_definition_ref("app.models", "User"));
    let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Struct(nominal.clone(), Arc::new(vec![])), "tests.shape")
      .expect("qualified user shape");
    let cloned_value = Calcit::Struct(CalcitStructValue::from_values(Arc::new(nominal.as_ref().clone()), vec![]));
    shape
      .validate_value(&cloned_value)
      .expect("a clone of the same qualified declaration and schema remains the same data type");

    let mut reloaded = CalcitStructDef::from_fields(EdnTag::new("User"), vec![EdnTag::new("name")]);
    reloaded.definition_ref = Some(Arc::from("app.models/User"));
    reloaded.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
    let stale_value = Calcit::Struct(CalcitStructValue::from_values(
      Arc::new(reloaded),
      vec![Calcit::Str(Arc::from("Ada"))],
    ));
    let error = shape
      .validate_value(&stale_value)
      .expect_err("a changed schema must invalidate the old shape proof");
    assert!(error.message.contains("expected nominal struct"), "unexpected error: {error}");
  }

  #[test]
  fn enforces_generic_where_bounds_while_deriving() {
    let marker = Arc::new(CalcitTrait::new(EdnTag::new("DataMarker"), vec![], vec![]));
    let bounded = Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("MarkedBox"),
      fields: Arc::new(vec![EdnTag::new("value")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")))]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![CalcitGenericBound {
        name: Arc::from("T"),
        traits: Arc::new(vec![marker.clone()]),
      }]),
      impls: vec![],
    });

    let rejected = DataShapeGraph::build(
      &CalcitTypeAnnotation::Struct(bounded.clone(), Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)])),
      "tests.shape",
    )
    .expect_err("Number does not implement the nominal marker trait");
    assert!(rejected.to_string().contains("does not satisfy"));

    let mut marked_value = CalcitStructDef::from_fields(EdnTag::new("MarkedValue"), vec![]);
    marked_value.impls.push(Arc::new(CalcitImpl {
      name: EdnTag::new("MarkedValueDataMarker"),
      origin: Some(marker),
      fields: Arc::new(vec![]),
      values: Arc::new(vec![]),
      associated_types: Arc::new(vec![]),
    }));
    DataShapeGraph::build(
      &CalcitTypeAnnotation::Struct(
        bounded,
        Arc::new(vec![Arc::new(CalcitTypeAnnotation::Struct(
          Arc::new(marked_value),
          Arc::new(vec![]),
        ))]),
      ),
      "tests.shape",
    )
    .expect("nominal marker implementation should satisfy the bound");
  }

  #[test]
  fn ffi_resource_data_shape_enforces_non_serializable_and_runtime_lease_invariants() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RELEASES: AtomicUsize = AtomicUsize::new(0);
    extern "C" fn release_stub(_handle: u64, _generation: u64) -> i32 {
      RELEASES.fetch_add(1, Ordering::SeqCst);
      0
    }

    let regex_struct = Arc::new(CalcitStructDef {
      definition_ref: Some(Arc::from("regex.core/Regex")),
      name: EdnTag::new("Regex"),
      fields: Arc::new(vec![EdnTag::new("source"), EdnTag::new("handle")]),
      declaration_fields: None,
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::String),
        Arc::new(CalcitTypeAnnotation::FfiResource),
      ]),
      field_defaults: Arc::new(vec![None, None]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });
    let regex_type = CalcitTypeAnnotation::Struct(regex_struct, Arc::new(vec![]));

    // Closed EDN parsing and map encoding must reject FfiResource (non-serializable).
    assert!(
      DataShapeGraph::build(&CalcitTypeAnnotation::FfiResource, "regex.core")
        .expect_err("closed EDN shape must reject FfiResource")
        .to_string()
        .contains("non-serializable")
    );
    assert!(
      DataShapeGraph::build(&regex_type, "regex.core")
        .expect_err("closed EDN shape must reject struct with FfiResource field")
        .to_string()
        .contains("non-serializable")
    );
    assert!(
      DataShapeGraph::build_for_encode(&CalcitTypeAnnotation::FfiResource, "regex.core")
        .expect_err("encode-map-as shape must reject FfiResource")
        .to_string()
        .contains("non-serializable")
    );
    assert!(
      DataShapeGraph::build_for_encode(&regex_type, "regex.core")
        .expect_err("encode-map-as shape must reject struct with FfiResource field")
        .to_string()
        .contains("non-serializable")
    );

    // Open runtime decode shape accepts genuine NativeFfiResource and rejects everything else.
    let open_shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::FfiResource, "regex.core")
      .expect("open runtime shape should accept FfiResource");
    assert!(open_shape.validate_value(&Calcit::new_str("not-a-resource")).is_err());
    assert!(open_shape.validate_value(&Calcit::Nil).is_err());
    let plain_anyref = Calcit::AnyRef(cirru_edn::EdnAnyRef::new(42usize));
    let plain_err = open_shape
      .validate_value(&plain_anyref)
      .expect_err("non-resource AnyRef must be rejected");
    assert!(plain_err.message.contains("expected ffi-resource, got any-ref"));

    let before = RELEASES.load(Ordering::SeqCst);
    {
      let resource = Calcit::AnyRef(
        crate::wasm::ffi_abi::new_test_resource_anyref("regex_test_lib", 11, 2, release_stub).expect("create test resource"),
      );
      open_shape.validate_value(&resource).expect("genuine resource must validate");
      assert!(crate::calcit::value_matches_type_annotation(
        &resource,
        &CalcitTypeAnnotation::FfiResource
      ));
      assert!(!crate::calcit::value_matches_type_annotation(
        &plain_anyref,
        &CalcitTypeAnnotation::FfiResource
      ));
    }
    assert_eq!(
      RELEASES.load(Ordering::SeqCst),
      before + 1,
      "dropping final FfiResource lease must trigger release exactly once"
    );
  }

  #[test]
  fn build_open_expands_deftype_alias_through_bound_type_slot() {
    let _guard = program::lock_program_test_state();
    let mut file = crate::program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::new(),
    };
    let alias_code = cirru_parser::parse("deftype PluginState (Map Tag Bool)")
      .expect("alias parses")
      .remove(0);
    let alias_calcit = crate::data::cirru::code_to_calcit(&alias_code, "app.schema", "PluginState", vec![]).expect("calcit parses");
    file.defs.insert(
      Arc::from("PluginState"),
      crate::program::ProgramDefEntry {
        tags: HashSet::new(),
        code: alias_calcit,
        schema: crate::calcit::DYNAMIC_TYPE.clone(),
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    );
    crate::program::PROGRAM_CODE_DATA
      .write()
      .expect("write program")
      .insert(Arc::from("app.schema"), file);

    crate::calcit::clear_type_slots();
    crate::calcit::install_entry_type_slots(HashMap::from([(
      Arc::from("plugin-state"),
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("app.schema/PluginState"), Arc::new(vec![]))),
    )]));

    let shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::TypeSlot(Arc::from("plugin-state")), "alerts.core")
      .expect("bound TypeSlot targeting a deftype alias must build a decoder DataShapeGraph");
    let valid = Calcit::Map(rpds::HashTrieMap::new_sync().insert(Calcit::tag("open"), Calcit::Bool(true)));
    let invalid = Calcit::Map(rpds::HashTrieMap::new_sync().insert(Calcit::tag("open"), Calcit::new_str("bad")));
    shape.validate_value(&valid).expect("bool value matches PluginState");
    assert!(shape.validate_value(&invalid).is_err(), "string value must fail PluginState check");

    crate::calcit::clear_type_slots();
  }

  #[test]
  fn union_with_ffi_resource_enforces_open_decode_only_and_release() {
    use crate::calcit::CalcitUnionDef;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RELEASES: AtomicUsize = AtomicUsize::new(0);
    extern "C" fn release_stub(_handle: u64, _generation: u64) -> i32 {
      RELEASES.fetch_add(1, Ordering::SeqCst);
      0
    }

    let _guard = program::lock_program_test_state();
    let info = Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from("regex.core"),
      at_def: Arc::from("PatternHandle"),
    });
    let sym = |name: &str| Calcit::Symbol {
      sym: Arc::from(name),
      info: info.clone(),
      location: None,
    };
    let union_def = CalcitUnionDef::new(EdnTag::new("PatternHandle"), vec![sym("String"), sym("FfiResource")])
      .with_definition_ref("regex.core", "PatternHandle");
    crate::program::PROGRAM_CODE_DATA.write().expect("write program").insert(
      Arc::from("regex.core"),
      crate::program::ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::from([(
          Arc::from("PatternHandle"),
          crate::program::ProgramDefEntry {
            tags: HashSet::new(),
            code: Calcit::UnionDef(Arc::new(union_def)),
            schema: crate::calcit::DYNAMIC_TYPE.clone(),
            doc: Arc::from(""),
            examples: vec![],
            ffi: None,
          },
        )]),
      },
    );

    let union_ty = CalcitTypeAnnotation::TypeRef(Arc::from("regex.core/PatternHandle"), Arc::new(vec![]));
    assert!(
      DataShapeGraph::build(&union_ty, "regex.core")
        .expect_err("closed EDN shape must reject PatternHandle with FfiResource")
        .to_string()
        .contains("non-serializable")
    );
    assert!(
      DataShapeGraph::build_for_encode(&union_ty, "regex.core")
        .expect_err("encode-map-as shape must reject PatternHandle with FfiResource")
        .to_string()
        .contains("non-serializable")
    );

    let open_shape = DataShapeGraph::build_open(&union_ty, "regex.core").expect("open shape must accept PatternHandle");
    open_shape
      .validate_value(&Calcit::new_str("abc"))
      .expect("String member must validate");
    assert!(open_shape.validate_value(&Calcit::Number(1.0)).is_err());
    let plain_anyref = Calcit::AnyRef(cirru_edn::EdnAnyRef::new(99usize));
    assert!(
      open_shape.validate_value(&plain_anyref).is_err(),
      "unmanaged AnyRef must not pass PatternHandle open decode"
    );

    let before = RELEASES.load(Ordering::SeqCst);
    {
      let resource = Calcit::AnyRef(
        crate::wasm::ffi_abi::new_test_resource_anyref("regex_union_lib", 17, 1, release_stub).expect("create test resource"),
      );
      open_shape
        .validate_value(&resource)
        .expect("genuine FfiResource lease must validate in PatternHandle");
    }
    assert_eq!(
      RELEASES.load(Ordering::SeqCst),
      before + 1,
      "dropping final FfiResource lease from PatternHandle decode must release once"
    );

    crate::program::PROGRAM_CODE_DATA
      .write()
      .expect("cleanup program")
      .remove("regex.core");
  }

  #[test]
  fn build_open_rejects_nested_option_hidden_behind_deftype_alias() {
    let _guard = program::lock_program_test_state();
    let option_prototype = CalcitStructValue::from_values(
      Arc::new(CalcitStructDef::from_fields(
        EdnTag::new("Option"),
        vec![EdnTag::new("none"), EdnTag::new("some")],
      )),
      vec![
        Calcit::List(Arc::new(CalcitList::default())),
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(0.0)]))),
      ],
    );
    let option_def = Arc::new(
      CalcitEnumDef::from_struct(option_prototype)
        .expect("option enum")
        .with_definition_ref("calcit.core", "Option"),
    );
    let prev_core_opt = program::lookup_runtime_ready("calcit.core", "Option");
    program::write_runtime_ready("calcit.core", "Option", Calcit::EnumDef(option_def)).expect("register core Option");

    let mut file = crate::program::ProgramFileData {
      import_map: HashMap::new(),
      defs: HashMap::new(),
    };
    let alias_code = cirru_parser::parse("deftype MaybeNum (Option Number)")
      .expect("alias parses")
      .remove(0);
    let alias_calcit = crate::data::cirru::code_to_calcit(&alias_code, "app.opt-alias", "MaybeNum", vec![]).expect("calcit parses");
    file.defs.insert(
      Arc::from("MaybeNum"),
      crate::program::ProgramDefEntry {
        tags: HashSet::new(),
        code: alias_calcit,
        schema: crate::calcit::DYNAMIC_TYPE.clone(),
        doc: Arc::from(""),
        examples: vec![],
        ffi: None,
      },
    );
    crate::program::PROGRAM_CODE_DATA
      .write()
      .expect("write program")
      .insert(Arc::from("app.opt-alias"), file);

    let nested_via_alias = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("app.opt-alias/MaybeNum"),
        Arc::new(vec![]),
      ))]),
    );
    let err = DataShapeGraph::build_open(&nested_via_alias, "app.opt-alias")
      .expect_err("Option<AliasToOption> must be rejected identically to Option<Option<T>>");
    assert!(
      err
        .to_string()
        .contains("nested Option<Option<T>> is not supported by decode-map-as"),
      "unexpected error: {err}"
    );

    crate::program::PROGRAM_CODE_DATA
      .write()
      .expect("cleanup program")
      .remove("app.opt-alias");
    if let Some(prev) = prev_core_opt {
      let _ = program::write_runtime_ready("calcit.core", "Option", prev);
    }
  }
}
