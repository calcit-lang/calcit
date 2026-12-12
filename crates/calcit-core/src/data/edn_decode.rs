use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use cirru_edn::{Edn, EdnEnumView, EdnStructView};

use crate::builtins::quick_build_atom;
use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::{self, Calcit, CalcitEnumValue, CalcitList, CalcitStructValue};

const MAX_DECODE_DEPTH: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EdnDecodeError {
  pub(crate) path: String,
  pub(crate) message: String,
  depth_exceeded: bool,
}

impl EdnDecodeError {
  fn at(path: &str, message: impl Into<String>) -> Self {
    Self {
      path: path.to_owned(),
      message: message.into(),
      depth_exceeded: false,
    }
  }

  fn depth_limit(path: &str) -> Self {
    Self {
      depth_exceeded: true,
      ..Self::at(path, format!("decode nesting exceeds {MAX_DECODE_DEPTH}"))
    }
  }
}

impl fmt::Display for EdnDecodeError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "parse-cirru-edn-as failed at {}: {}", self.path, self.message)
  }
}

pub(crate) fn decode(shape: &DataShapeGraph, input: &Edn) -> Result<Calcit, EdnDecodeError> {
  let value = Decoder { shape }.decode_node(shape.root, input, "$", 0)?;
  if cfg!(debug_assertions) {
    shape
      .validate_value(&value)
      .map_err(|error| EdnDecodeError::at(&error.path, format!("internal data shape invariant failed: {}", error.message)))?;
  }
  Ok(value)
}

/// Decode an already-evaluated Calcit value at an application boundary. This
/// is deliberately distinct from Cirru EDN: named structs accept maps and
/// nominal `Option<T>` fields accept their raw payloads.
pub(crate) fn decode_map(shape: &DataShapeGraph, input: &Calcit) -> Result<Calcit, EdnDecodeError> {
  let value = MapDecoder { shape }.decode_node(shape.root, input, "$", 0)?;
  if cfg!(debug_assertions) {
    shape.validate_value(&value).map_err(|error| {
      EdnDecodeError::at(
        &error.path,
        format!("internal runtime-map decoder invariant failed: {}", error.message),
      )
    })?;
  }
  Ok(value)
}

/// Decode `input` against one node of `shape`, as a union member is tried.
/// `depth` is where the member sits, so the nesting limit matches a full decode.
pub(crate) fn decode_map_node(shape: &DataShapeGraph, node_id: usize, input: &Calcit, depth: usize) -> Result<Calcit, EdnDecodeError> {
  MapDecoder { shape }.decode_node(node_id, input, "$", depth)
}

fn decoded_value_unchanged(raw: &Calcit, decoded: &Calcit) -> bool {
  match (raw, decoded) {
    (Calcit::Number(a), Calcit::Number(b)) => a.to_bits() == b.to_bits(),
    _ => crate::builtins::is_identical(raw, decoded),
  }
}

struct MapDecoder<'a> {
  shape: &'a DataShapeGraph,
}

/// Unwrap one layer of a canonical closed wire value, preserving nested values
/// for the target shape to validate. Other nominal enums are never converted.
fn unwrap_wire_shallow(value: &Calcit, path: &str) -> Result<Option<Calcit>, EdnDecodeError> {
  let Calcit::Enum(wire) = value else { return Ok(None) };
  let Some(def) = &wire.sum_type else { return Ok(None) };
  let Some(name) = def.definition_ref().map(|s| s.as_ref()) else {
    return Ok(None);
  };
  let is_edn = name == "calcit.core/EdnValue";
  if !is_edn && name != "calcit.core/JsonValue" {
    return Ok(None);
  }
  let Calcit::Tag(tag) = wire.tag.as_ref() else {
    return Err(EdnDecodeError::at(path, "wire value variant must be a tag"));
  };
  let tag = tag.ref_str();
  let payload = wire.extra.as_ref();
  let converted = match (tag, payload) {
    ("nil", []) if is_edn => Calcit::Nil,
    ("null", []) if !is_edn => Calcit::Nil,
    ("bool", [value @ Calcit::Bool(_)]) | ("number", [value @ Calcit::Number(_)]) | ("string", [value @ Calcit::Str(_)]) => {
      value.clone()
    }
    ("list", [value @ Calcit::List(_)]) if is_edn => value.clone(),
    ("array", [value @ Calcit::List(_)]) if !is_edn => value.clone(),
    ("set", [value @ Calcit::Set(_)]) if is_edn => value.clone(),
    ("object", [value @ Calcit::Map(_)]) if !is_edn => value.clone(),
    ("tag", [Calcit::Str(value)]) if is_edn => Calcit::tag(value),
    ("symbol", [Calcit::Str(value)]) if is_edn => Calcit::Symbol {
      sym: value.clone(),
      info: Arc::new(calcit::CalcitSymbolInfo {
        at_ns: calcit::GEN_NS.into(),
        at_def: calcit::GENERATED_DEF.into(),
      }),
      location: None,
    },
    ("map", [value @ Calcit::Map(_)]) if is_edn => value.clone(),
    _ => return Err(EdnDecodeError::at(path, format!("invalid {name} :{tag} payload"))),
  };
  Ok(Some(converted))
}

fn unwrap_wire_deep(value: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
  if depth > MAX_DECODE_DEPTH {
    return Err(EdnDecodeError::depth_limit(path));
  }
  let Some(value) = unwrap_wire_shallow(value, path)? else {
    return Ok(value.clone());
  };
  match value {
    Calcit::List(items) => {
      let values = items
        .iter()
        .map(|item| unwrap_wire_deep(item, path, depth + 1))
        .collect::<Result<Vec<_>, _>>()?;
      Ok(Calcit::from(values))
    }
    Calcit::Set(items) => {
      let mut values = rpds::HashTrieSet::new_sync();
      for item in &items {
        let decoded = unwrap_wire_deep(item, path, depth + 1)?;
        if values.contains(&decoded) {
          return Err(EdnDecodeError::at(path, "duplicate decoded set value"));
        }
        values.insert_mut(decoded);
      }
      Ok(Calcit::Set(values))
    }
    Calcit::Map(items) => {
      let mut values = rpds::HashTrieMap::new_sync();
      for (key, value) in &items {
        let decoded_key = unwrap_wire_deep(key, path, depth + 1)?;
        if values.contains_key(&decoded_key) {
          return Err(EdnDecodeError::at(path, "duplicate decoded map key"));
        }
        values.insert_mut(decoded_key, unwrap_wire_deep(value, path, depth + 1)?);
      }
      Ok(Calcit::Map(values))
    }
    other => Ok(other),
  }
}

impl MapDecoder<'_> {
  fn decode_node(&self, node_id: usize, input: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
    if depth > MAX_DECODE_DEPTH {
      return Err(EdnDecodeError::depth_limit(path));
    }
    let node = self
      .shape
      .nodes
      .get(node_id)
      .ok_or_else(|| EdnDecodeError::at(path, format!("invalid data shape node #{node_id}")))?;
    // Exact nominal targets and union/Option dispatch inspect the original
    // value first; all other shapes decode one wire layer at a time.
    let exact_enum = matches!(node, DataShapeNode::Enum { .. }) && node.accepts_runtime_kind(input);
    let mut converted = if exact_enum || matches!(node, DataShapeNode::Union { .. } | DataShapeNode::MapOption { .. }) {
      None
    } else if matches!(node, DataShapeNode::Dynamic) && unwrap_wire_shallow(input, path)?.is_some() {
      Some(unwrap_wire_deep(input, path, depth)?)
    } else {
      unwrap_wire_shallow(input, path)?
    };
    // Only struct field lookup needs Tag/String keys before child decoding.
    // A Map target must retain wire keys for nominal or recursive key types.
    if matches!(node, DataShapeNode::Struct { .. })
      && let Some(Calcit::Map(entries)) = converted.as_ref()
    {
      let mut fields = rpds::HashTrieMap::new_sync();
      for (key, value) in entries {
        let key = unwrap_wire_shallow(key, path)?.unwrap_or_else(|| key.clone());
        if fields.contains_key(&key) {
          return Err(EdnDecodeError::at(path, "duplicate decoded map key"));
        }
        fields.insert_mut(key, value.clone());
      }
      converted = Some(Calcit::Map(fields));
    }
    let wire_input = converted.is_some();
    let input = converted.as_ref().unwrap_or(input);
    match node {
      DataShapeNode::Dynamic => Ok(input.to_owned()),
      DataShapeNode::Nil => {
        if matches!(input, Calcit::Nil) {
          Ok(Calcit::Nil)
        } else {
          Err(map_kind_mismatch(path, "nil", input))
        }
      }
      DataShapeNode::Unit => {
        if matches!(input, Calcit::Unit) {
          Ok(Calcit::Unit)
        } else {
          Err(map_kind_mismatch(path, "&unit", input))
        }
      }
      DataShapeNode::Bool => {
        if matches!(input, Calcit::Bool(_)) {
          Ok(input.to_owned())
        } else {
          Err(map_kind_mismatch(path, "bool", input))
        }
      }
      DataShapeNode::Number => {
        if matches!(input, Calcit::Number(_)) {
          Ok(input.to_owned())
        } else {
          Err(map_kind_mismatch(path, "number", input))
        }
      }
      DataShapeNode::Numeric(kind) => match input {
        Calcit::Number(value) if kind.accepts(*value) => Ok(input.to_owned()),
        Calcit::Number(value) => Err(EdnDecodeError::at(
          path,
          format!("number {value} does not fit {}", kind.canonical_name()),
        )),
        _ => Err(map_kind_mismatch(path, kind.canonical_name(), input)),
      },
      DataShapeNode::String => {
        if matches!(input, Calcit::Str(_)) {
          Ok(input.to_owned())
        } else {
          Err(map_kind_mismatch(path, "string", input))
        }
      }
      DataShapeNode::Symbol => {
        if matches!(input, Calcit::Symbol { .. }) {
          Ok(input.to_owned())
        } else {
          Err(map_kind_mismatch(path, "symbol", input))
        }
      }
      DataShapeNode::Tag => {
        if matches!(input, Calcit::Tag(_)) {
          Ok(input.to_owned())
        } else {
          Err(map_kind_mismatch(path, "tag", input))
        }
      }
      DataShapeNode::Buffer => {
        if matches!(input, Calcit::Buffer(_)) {
          Ok(input.to_owned())
        } else {
          Err(map_kind_mismatch(path, "buffer", input))
        }
      }
      DataShapeNode::CirruQuote => {
        if matches!(input, Calcit::CirruQuote(_)) {
          Ok(input.to_owned())
        } else {
          Err(map_kind_mismatch(path, "cirru-quote", input))
        }
      }
      DataShapeNode::FfiResource => {
        if crate::calcit::type_annotation::is_native_ffi_resource_value(input) {
          Ok(input.to_owned())
        } else {
          Err(map_kind_mismatch(path, "ffi-resource", input))
        }
      }
      DataShapeNode::MapOption { nominal, inner, .. } => {
        if let Calcit::Enum(enum_value) = input
          // Runtime values reconstructed from snapshots may carry a distinct Arc for the
          // canonical core Option declaration; the canonical type path is enforced while
          // building the graph, so retain the nominal name fallback here.
          && enum_value.sum_type.as_ref().is_some_and(|actual| {
            Arc::ptr_eq(actual, nominal)
              || actual.same_nominal_definition(nominal)
              || ((actual.definition_ref().is_none() || nominal.definition_ref().is_none()) && actual.name() == nominal.name())
          })
        {
          return match (enum_value.tag.as_ref(), enum_value.extra.as_ref()) {
            (Calcit::Tag(tag), []) if tag.ref_str() == "none" => Ok(input.to_owned()),
            (Calcit::Tag(tag), [item]) if tag.ref_str() == "some" => {
              let decoded = self.decode_node(*inner, item, path, depth + 1)?;
              // Keep the validated value itself when decoding changed nothing, so `identical?` holds.
              // Only a value of the same declaration is kept; a name-only match is rebuilt with `nominal`.
              let same_nominal = enum_value
                .sum_type
                .as_ref()
                .is_some_and(|actual| Arc::ptr_eq(actual, nominal) || actual.same_nominal_definition(nominal));
              if same_nominal && &decoded == item {
                return Ok(input.to_owned());
              }
              Ok(Calcit::Enum(CalcitEnumValue {
                tag: enum_value.tag.clone(),
                extra: vec![decoded].into(),
                sum_type: Some(nominal.clone()),
              }))
            }
            _ => Err(EdnDecodeError::at(path, "invalid Option value")),
          };
        }
        // A raw `nil` and a wire `nil` (`EdnValue :nil` / `JsonValue :null`) both mean
        // absence here, matching the JS decoder. The inner type is tried first so a
        // payload that itself admits `nil` (such as `Option Nil`) keeps `Option :some`.
        if matches!(input, Calcit::Nil) || matches!(unwrap_wire_shallow(input, path)?, Some(Calcit::Nil)) {
          return match self.decode_node(*inner, input, path, depth + 1) {
            Ok(value) => Ok(Calcit::Enum(CalcitEnumValue {
              tag: Arc::new(Calcit::tag("some")),
              extra: vec![value].into(),
              sum_type: Some(nominal.clone()),
            })),
            Err(error) if error.depth_exceeded => Err(error),
            Err(_) => Ok(Calcit::Enum(CalcitEnumValue {
              tag: Arc::new(Calcit::tag("none")),
              extra: vec![].into(),
              sum_type: Some(nominal.clone()),
            })),
          };
        }
        let payload = self.decode_node(*inner, input, path, depth + 1)?;
        Ok(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::Tag(cirru_edn::EdnTag::new("some"))),
          extra: vec![payload].into(),
          sum_type: Some(nominal.clone()),
        }))
      }
      DataShapeNode::List(inner) => {
        let Calcit::List(items) = input else {
          return Err(map_kind_mismatch(path, "list", input));
        };
        let mut values = Vec::with_capacity(items.len());
        let mut unchanged = true;
        for (idx, item) in items.iter().enumerate() {
          let decoded = self.decode_node(*inner, item, &format!("{path}[{idx}]"), depth + 1)?;
          unchanged &= decoded_value_unchanged(item, &decoded);
          values.push(decoded);
        }
        if unchanged {
          Ok(input.to_owned())
        } else {
          Ok(Calcit::List(Arc::new(CalcitList::Vector(values))))
        }
      }
      DataShapeNode::Tuple(slots) => {
        let Calcit::List(items) = input else {
          return Err(map_kind_mismatch(path, "tuple", input));
        };
        if items.len() != slots.len() {
          return Err(tuple_length_error(path, slots.len(), items.len()));
        }
        let mut values = Vec::with_capacity(items.len());
        let mut unchanged = true;
        for (idx, (slot, item)) in slots.iter().zip(items.iter()).enumerate() {
          let decoded = self.decode_node(*slot, item, &format!("{path}[{idx}]"), depth + 1)?;
          unchanged &= decoded_value_unchanged(item, &decoded);
          values.push(decoded);
        }
        if unchanged {
          Ok(input.to_owned())
        } else {
          Ok(Calcit::List(Arc::new(CalcitList::Vector(values))))
        }
      }
      DataShapeNode::Set(inner) => {
        let Calcit::Set(items) = input else {
          return Err(map_kind_mismatch(path, "set", input));
        };
        let mut values = rpds::HashTrieSet::new_sync();
        let mut unchanged = true;
        for item in items {
          let decoded = self.decode_node(*inner, item, &format!("{path}.item"), depth + 1)?;
          if values.contains(&decoded) {
            return Err(EdnDecodeError::at(path, "duplicate decoded set value"));
          }
          unchanged &= decoded_value_unchanged(item, &decoded);
          values.insert_mut(decoded);
        }
        if unchanged { Ok(input.to_owned()) } else { Ok(Calcit::Set(values)) }
      }
      DataShapeNode::Map { key, value } => {
        let Calcit::Map(items) = input else {
          return Err(map_kind_mismatch(path, "map", input));
        };
        let mut values = rpds::HashTrieMap::new_sync();
        let mut unchanged = true;
        for (raw_key, raw_value) in items {
          let decoded_key = self.decode_node(*key, raw_key, &format!("{path}.key"), depth + 1)?;
          let decoded_value = self.decode_node(*value, raw_value, &format!("{path}.value"), depth + 1)?;
          if values.contains_key(&decoded_key) {
            return Err(EdnDecodeError::at(path, "duplicate decoded map key"));
          }
          unchanged &= decoded_value_unchanged(raw_key, &decoded_key) && decoded_value_unchanged(raw_value, &decoded_value);
          values.insert_mut(decoded_key, decoded_value);
        }
        if unchanged { Ok(input.to_owned()) } else { Ok(Calcit::Map(values)) }
      }
      DataShapeNode::Struct { nominal, fields, .. } => {
        if let Calcit::Struct(actual) = input {
          if !Arc::ptr_eq(&actual.struct_ref, nominal) && !actual.struct_ref.same_nominal_definition(nominal) {
            return Err(EdnDecodeError::at(
              path,
              format!("expected nominal struct :{}, got :{}", nominal.name, actual.struct_ref.name),
            ));
          }
          if actual.values.len() != fields.len() {
            return Err(EdnDecodeError::at(
              path,
              format!(
                "struct :{} expects {} value(s), got {}",
                nominal.name,
                fields.len(),
                actual.values.len()
              ),
            ));
          }
          let mut values = Vec::with_capacity(fields.len());
          for (idx, (field, child)) in fields.iter().enumerate() {
            if actual.struct_ref.fields.get(idx) != Some(field) {
              return Err(EdnDecodeError::at(
                path,
                format!("struct :{} field #{idx} does not match :{field}", nominal.name),
              ));
            }
            values.push(self.decode_node(*child, &actual.values[idx], &format!("{path}.{}", field.ref_str()), depth + 1)?);
          }
          if values.as_slice() == actual.values.as_ref() {
            return Ok(input.to_owned());
          }
          return Ok(Calcit::Struct(CalcitStructValue::from_values(nominal.clone(), values)));
        }
        let Calcit::Map(items) = input else {
          return Err(map_kind_mismatch(path, &format!("map for struct :{}", nominal.name), input));
        };
        // Typed JS currently projects known fields for closed wire maps.
        // Preserve the existing strict check for ordinary Native runtime maps.
        if !wire_input {
          let mut seen_fields = HashSet::new();
          for key in items.keys() {
            let name = match key {
              Calcit::Tag(tag) => tag.ref_str(),
              Calcit::Str(text) => text,
              _ => return Err(EdnDecodeError::at(path, "struct map keys must be tags or strings")),
            };
            if !fields.iter().any(|(field, _)| field.ref_str() == name) {
              return Err(EdnDecodeError::at(
                path,
                format!("struct :{} has unknown field :{name}", nominal.name),
              ));
            }
            if !seen_fields.insert(name) {
              return Err(EdnDecodeError::at(
                path,
                format!("struct :{} has duplicate field :{name}", nominal.name),
              ));
            }
          }
        }
        let mut values = Vec::with_capacity(fields.len());
        for (field, child) in fields {
          let raw = items
            .get(&Calcit::Tag(field.clone()))
            .or_else(|| items.get(&Calcit::Str(Arc::from(field.ref_str()))));
          match (raw, self.shape.nodes.get(*child)) {
            (Some(value), _) => values.push(self.decode_node(*child, value, &format!("{path}.{}", field.ref_str()), depth + 1)?),
            (None, Some(DataShapeNode::MapOption { nominal, .. })) => values.push(Calcit::Enum(CalcitEnumValue {
              tag: Arc::new(Calcit::Tag(cirru_edn::EdnTag::new("none"))),
              extra: vec![].into(),
              sum_type: Some(nominal.clone()),
            })),
            (None, _) => {
              return Err(EdnDecodeError::at(
                path,
                format!("struct :{} is missing required field :{}", nominal.name, field.ref_str()),
              ));
            }
          }
        }
        Ok(Calcit::Struct(CalcitStructValue::from_values(nominal.clone(), values)))
      }
      DataShapeNode::Enum { nominal, variants, .. } => {
        let Calcit::Enum(enum_value) = input else {
          return Err(map_kind_mismatch(path, &format!("enum :{}", nominal.name()), input));
        };
        let Some(actual_nominal) = enum_value.sum_type.as_ref() else {
          return Err(EdnDecodeError::at(path, format!("expected nominal enum :{}", nominal.name())));
        };
        if !Arc::ptr_eq(actual_nominal, nominal) && !actual_nominal.same_nominal_definition(nominal) {
          return Err(EdnDecodeError::at(
            path,
            format!("expected enum :{}, got :{}", nominal.name(), actual_nominal.name()),
          ));
        }
        let Calcit::Tag(tag) = enum_value.tag.as_ref() else {
          return Err(EdnDecodeError::at(path, "enum variant is not a tag"));
        };
        let Some((_, payload_nodes)) = variants.iter().find(|(candidate, _)| candidate == tag) else {
          return Err(EdnDecodeError::at(path, format!("enum :{} has no variant :{tag}", nominal.name())));
        };
        if enum_value.extra.len() != payload_nodes.len() {
          return Err(EdnDecodeError::at(
            path,
            format!(
              "enum :{} variant :{tag} expects {} payload(s), got {}",
              nominal.name(),
              payload_nodes.len(),
              enum_value.extra.len()
            ),
          ));
        }
        let mut values = Vec::with_capacity(payload_nodes.len());
        for (idx, (payload_node, item)) in payload_nodes.iter().zip(enum_value.extra.iter()).enumerate() {
          values.push(self.decode_node(*payload_node, item, &format!("{path}.payload[{idx}]"), depth + 1)?);
        }
        // Keep the validated value itself when decoding changed nothing, so `identical?` holds.
        if values.as_slice() == enum_value.extra.as_ref() {
          return Ok(input.to_owned());
        }
        Ok(Calcit::Enum(CalcitEnumValue {
          tag: enum_value.tag.clone(),
          extra: values.into(),
          sum_type: Some(nominal.clone()),
        }))
      }
      DataShapeNode::Union { name, members, .. } => {
        let exact = self.shape.union_candidates(members, input, false);
        let wire = unwrap_wire_shallow(input, path)?;
        let candidates = if wire.is_some() && !exact.is_empty() {
          exact
        } else {
          let probe = wire.as_ref().unwrap_or(input);
          let mut candidates = self.shape.union_candidates(members, probe, true);
          if matches!(probe, Calcit::Nil) {
            candidates = members
              .iter()
              .copied()
              .filter(|member| {
                candidates.contains(member) || matches!(self.shape.nodes.get(*member), Some(DataShapeNode::MapOption { .. }))
              })
              .collect();
          }
          candidates
        };
        let mut first_error = None;
        for member in candidates {
          match self.decode_node(member, input, path, depth + 1) {
            Ok(value) => return Ok(value),
            Err(error) => {
              first_error.get_or_insert(error);
            }
          }
        }
        Err(first_error.unwrap_or_else(|| map_kind_mismatch(path, &self.shape.describe_union(name, members), input)))
      }
      DataShapeNode::Ref(inner) => {
        let Calcit::Ref(_, value_and_listeners) = input else {
          return Err(map_kind_mismatch(path, "ref", input));
        };
        let inner_value = value_and_listeners
          .lock()
          .map_err(|_| EdnDecodeError::at(path, "cannot read poisoned ref"))?
          .0
          .clone();
        Ok(quick_build_atom(self.decode_node(
          *inner,
          &inner_value,
          &format!("{path}.value"),
          depth + 1,
        )?))
      }
    }
  }
}

fn map_kind_mismatch(path: &str, expected: &str, actual: &Calcit) -> EdnDecodeError {
  EdnDecodeError::at(
    path,
    format!("expected {expected}, got {}", crate::calcit::brief_type_of_value(actual)),
  )
}

struct Decoder<'a> {
  shape: &'a DataShapeGraph,
}

impl Decoder<'_> {
  fn decode_node(&self, node_id: usize, input: &Edn, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
    if depth > MAX_DECODE_DEPTH {
      return Err(EdnDecodeError::depth_limit(path));
    }
    let Some(node) = self.shape.nodes.get(node_id) else {
      return Err(EdnDecodeError::at(path, format!("invalid data shape node #{node_id}")));
    };

    match node {
      DataShapeNode::Dynamic | DataShapeNode::FfiResource | DataShapeNode::MapOption { .. } => Err(EdnDecodeError::at(
        path,
        "internal decoder error: open runtime-map node is unavailable for Cirru EDN",
      )),
      DataShapeNode::Nil => match input {
        Edn::Nil => Ok(Calcit::Nil),
        _ => Err(kind_mismatch(path, "nil", input)),
      },
      DataShapeNode::Unit => Err(EdnDecodeError::at(path, "Cirru EDN cannot decode &unit")),
      DataShapeNode::Bool => match input {
        Edn::Bool(value) => Ok(Calcit::Bool(*value)),
        _ => Err(kind_mismatch(path, "bool", input)),
      },
      DataShapeNode::Number => match input {
        Edn::Number(value) => Ok(Calcit::Number(*value)),
        _ => Err(kind_mismatch(path, "number", input)),
      },
      DataShapeNode::Numeric(kind) => match input {
        Edn::Number(value) if kind.accepts(*value) => Ok(Calcit::Number(*value)),
        Edn::Number(value) => Err(EdnDecodeError::at(
          path,
          format!("number {value} does not fit {}", kind.canonical_name()),
        )),
        _ => Err(kind_mismatch(path, kind.canonical_name(), input)),
      },
      DataShapeNode::String => match input {
        Edn::Str(value) => Ok(Calcit::Str(value.clone())),
        _ => Err(kind_mismatch(path, "string", input)),
      },
      DataShapeNode::Symbol => match input {
        Edn::Symbol(value) => Ok(Calcit::Symbol {
          sym: value.clone(),
          info: Arc::new(crate::calcit::CalcitSymbolInfo {
            at_ns: calcit::GEN_NS.into(),
            at_def: calcit::GENERATED_DEF.into(),
          }),
          location: None,
        }),
        _ => Err(kind_mismatch(path, "symbol", input)),
      },
      DataShapeNode::Tag => match input {
        Edn::Tag(value) => Ok(Calcit::Tag(value.clone())),
        _ => Err(kind_mismatch(path, "tag", input)),
      },
      DataShapeNode::Buffer => match input {
        Edn::Buffer(value) => Ok(Calcit::Buffer(Arc::from(value.as_slice()))),
        _ => Err(kind_mismatch(path, "buffer", input)),
      },
      DataShapeNode::CirruQuote => match input {
        Edn::Quote(value) => Ok(Calcit::CirruQuote(value.clone())),
        _ => Err(kind_mismatch(path, "cirru-quote", input)),
      },
      DataShapeNode::List(inner) => match input {
        Edn::List(items) => {
          let mut values = Vec::with_capacity(items.0.len());
          for (idx, item) in items.0.iter().enumerate() {
            values.push(self.decode_node(*inner, item, &format!("{path}[{idx}]"), depth + 1)?);
          }
          Ok(Calcit::List(Arc::new(CalcitList::Vector(values))))
        }
        _ => Err(kind_mismatch(path, "list", input)),
      },
      DataShapeNode::Tuple(slots) => match input {
        Edn::List(items) => {
          if items.0.len() != slots.len() {
            return Err(tuple_length_error(path, slots.len(), items.0.len()));
          }
          let mut values = Vec::with_capacity(slots.len());
          for (idx, (slot, item)) in slots.iter().zip(items.0.iter()).enumerate() {
            values.push(self.decode_node(*slot, item, &format!("{path}[{idx}]"), depth + 1)?);
          }
          Ok(Calcit::List(Arc::new(CalcitList::Vector(values))))
        }
        _ => Err(kind_mismatch(path, "tuple", input)),
      },
      DataShapeNode::Set(inner) => match input {
        Edn::Set(items) => {
          let mut values = rpds::HashTrieSet::new_sync();
          for item in items.0.iter() {
            let item_path = format!("{path}.item");
            let decoded = self.decode_node(*inner, item, &item_path, depth + 1)?;
            if values.contains(&decoded) {
              return Err(EdnDecodeError::at(&item_path, "duplicate decoded set value"));
            }
            values.insert_mut(decoded);
          }
          Ok(Calcit::Set(values))
        }
        _ => Err(kind_mismatch(path, "set", input)),
      },
      DataShapeNode::Map { key, value } => match input {
        Edn::Map(entries) => {
          let mut values = rpds::HashTrieMap::new_sync();
          for (raw_key, raw_value) in entries.0.iter() {
            let key_path = format!("{path}.key");
            let decoded_key = self.decode_node(*key, raw_key, &key_path, depth + 1)?;
            if values.contains_key(&decoded_key) {
              return Err(EdnDecodeError::at(&key_path, "duplicate decoded map key"));
            }
            let decoded_value = self.decode_node(*value, raw_value, &format!("{path}.value"), depth + 1)?;
            values.insert_mut(decoded_key, decoded_value);
          }
          Ok(Calcit::Map(values))
        }
        _ => Err(kind_mismatch(path, "map", input)),
      },
      DataShapeNode::Union { name, members, .. } => {
        let mut first_error = None;
        for member in members {
          if !self.shape.nodes.get(*member).is_some_and(|node| edn_matches_kind(node, input)) {
            continue;
          }
          match self.decode_node(*member, input, path, depth + 1) {
            Ok(value) => return Ok(value),
            Err(error) => {
              first_error.get_or_insert(error);
            }
          }
        }
        Err(first_error.unwrap_or_else(|| kind_mismatch(path, &self.shape.describe_union(name, members), input)))
      }
      DataShapeNode::Ref(inner) => match input {
        Edn::Atom(value) => {
          let decoded = self.decode_node(*inner, value, &format!("{path}.value"), depth + 1)?;
          Ok(quick_build_atom(decoded))
        }
        _ => Err(kind_mismatch(path, "atom", input)),
      },
      DataShapeNode::Struct { nominal, fields, .. } => match input {
        Edn::Struct(EdnStructView { name, pairs }) => {
          if name.as_ref() != nominal.name.ref_str() {
            return Err(EdnDecodeError::at(
              path,
              format!("expected struct {}, got struct {name}", nominal.name),
            ));
          }

          let expected_names: HashSet<&str> = fields.iter().map(|(field, _)| field.ref_str()).collect();
          let actual_names: HashSet<&str> = pairs.iter().map(|(field, _)| field.ref_str()).collect();
          if actual_names.len() != pairs.len() {
            let duplicates = sorted_duplicate_names(pairs.iter().map(|(field, _)| field.ref_str()));
            return Err(EdnDecodeError::at(
              path,
              format!("struct :{} has duplicate fields [{}]", nominal.name, duplicates.join(", ")),
            ));
          }
          if expected_names != actual_names {
            let missing = sorted_name_diff(&expected_names, &actual_names);
            let unknown = sorted_name_diff(&actual_names, &expected_names);
            return Err(EdnDecodeError::at(
              path,
              format!(
                "struct :{} fields mismatch; missing [{}], unknown [{}]",
                nominal.name,
                missing.join(", "),
                unknown.join(", ")
              ),
            ));
          }

          let mut values = Vec::with_capacity(fields.len());
          for (field, field_node) in fields {
            let (_, raw_value) = pairs
              .iter()
              .find(|(candidate, _)| candidate == field)
              .expect("struct field sets were checked");
            values.push(self.decode_node(*field_node, raw_value, &format!("{path}.{}", field.ref_str()), depth + 1)?);
          }
          Ok(Calcit::Struct(CalcitStructValue::from_values(nominal.clone(), values)))
        }
        _ => Err(kind_mismatch(path, &format!("struct :{}", nominal.name), input)),
      },
      DataShapeNode::Enum { nominal, variants, .. } => match input {
        Edn::Enum(EdnEnumView { variant, type_name, extra }) => {
          let Some(actual_enum_name) = type_name.as_deref() else {
            return Err(EdnDecodeError::at(
              path,
              format!("expected enum :{}, got anonymous enum", nominal.name()),
            ));
          };
          if actual_enum_name != nominal.name().ref_str() {
            return Err(EdnDecodeError::at(
              path,
              format!("expected enum :{}, got enum :{actual_enum_name}", nominal.name()),
            ));
          }
          let actual_tag = variant.as_ref();
          let Some((variant_tag, payload_nodes)) = variants.iter().find(|(candidate, _)| candidate.ref_str() == actual_tag) else {
            return Err(EdnDecodeError::at(
              path,
              format!("enum :{} has no variant :{actual_tag}", nominal.name()),
            ));
          };
          if extra.len() != payload_nodes.len() {
            return Err(EdnDecodeError::at(
              path,
              format!(
                "enum :{} variant :{} expects {} payload(s), got {}",
                nominal.name(),
                variant_tag,
                payload_nodes.len(),
                extra.len()
              ),
            ));
          }
          let mut values = Vec::with_capacity(payload_nodes.len());
          for (idx, (payload_node, raw_value)) in payload_nodes.iter().zip(extra.iter()).enumerate() {
            values.push(self.decode_node(*payload_node, raw_value, &format!("{path}.payload[{idx}]"), depth + 1)?);
          }
          Ok(Calcit::Enum(CalcitEnumValue {
            tag: Arc::new(Calcit::Tag(variant_tag.clone())),
            extra: values.into(),
            sum_type: Some(nominal.clone()),
          }))
        }
        _ => Err(kind_mismatch(path, &format!("enum :{}", nominal.name()), input)),
      },
    }
  }
}

fn edn_kind(value: &Edn) -> &'static str {
  match value {
    Edn::Nil => "nil",
    Edn::Bool(_) => "bool",
    Edn::Number(_) => "number",
    Edn::Symbol(_) => "symbol",
    Edn::Tag(_) => "tag",
    Edn::Str(_) => "string",
    Edn::Quote(_) => "cirru-quote",
    Edn::Enum(enum_value) if enum_value.type_name.is_some() => "enum",
    Edn::Enum(_) => "anonymous-enum",
    Edn::List(_) => "list",
    Edn::Set(_) => "set",
    Edn::Map(_) => "map",
    Edn::Struct(_) => "struct",
    Edn::Buffer(_) => "buffer",
    Edn::AnyRef(_) => "any-ref",
    Edn::Atom(_) => "atom",
  }
}

/// Shallow runtime-kind test that selects a union member for Cirru EDN input.
fn edn_matches_kind(node: &DataShapeNode, input: &Edn) -> bool {
  match (node, input) {
    (DataShapeNode::Number | DataShapeNode::Numeric(_), Edn::Number(_)) => true,
    (DataShapeNode::Bool, Edn::Bool(_)) => true,
    (DataShapeNode::String, Edn::Str(_)) => true,
    (DataShapeNode::Symbol, Edn::Symbol(_)) => true,
    (DataShapeNode::Tag, Edn::Tag(_)) => true,
    (DataShapeNode::Buffer, Edn::Buffer(_)) => true,
    (DataShapeNode::CirruQuote, Edn::Quote(_)) => true,
    (DataShapeNode::List(_) | DataShapeNode::Tuple(_), Edn::List(_)) => true,
    (DataShapeNode::Set(_), Edn::Set(_)) => true,
    (DataShapeNode::Map { .. }, Edn::Map(_)) => true,
    (DataShapeNode::Ref(_), Edn::Atom(_)) => true,
    (DataShapeNode::Struct { nominal, .. }, Edn::Struct(EdnStructView { name, .. })) => name.as_ref() == nominal.name.ref_str(),
    (DataShapeNode::Enum { nominal, .. }, Edn::Enum(EdnEnumView { type_name, .. })) => {
      type_name.as_deref() == Some(nominal.name().ref_str())
    }
    _ => false,
  }
}

fn tuple_length_error(path: &str, expected: usize, actual: usize) -> EdnDecodeError {
  EdnDecodeError::at(path, format!("expected tuple of {expected} items, got {actual}"))
}

fn kind_mismatch(path: &str, expected: &str, actual: &Edn) -> EdnDecodeError {
  EdnDecodeError::at(path, format!("expected {expected}, got {}", edn_kind(actual)))
}

fn sorted_name_diff<'a>(left: &HashSet<&'a str>, right: &HashSet<&'a str>) -> Vec<&'a str> {
  let mut values: Vec<&str> = left.difference(right).copied().collect();
  values.sort_unstable();
  values
}

fn sorted_duplicate_names<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
  let mut seen = HashSet::new();
  let mut duplicates = HashSet::new();
  for value in values {
    if !seen.insert(value) {
      duplicates.insert(value);
    }
  }
  let mut values: Vec<&str> = duplicates.into_iter().collect();
  values.sort_unstable();
  values
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::data_shape::DataShapeGraph;
  use crate::calcit::{CalcitEnumDef, CalcitStructDef, CalcitTypeAnnotation, EnumVariant};
  use cirru_edn::EdnTag;

  fn person_struct() -> Arc<CalcitStructDef> {
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Person"),
      fields: Arc::new(vec![EdnTag::new("age"), EdnTag::new("name")]),
      declaration_fields: None,
      field_types: Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    })
  }

  #[test]
  fn runtime_list_decode_keeps_identity_only_when_every_element_is_unchanged() {
    let numbers = DataShapeGraph::from_nodes(0, vec![DataShapeNode::List(1), DataShapeNode::Number]).unwrap();
    let input = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(1.0), Calcit::Number(2.0)])));
    let decoded = decode_map(&numbers, &input).expect("valid list");
    assert!(crate::builtins::is_identical(&input, &decoded));
    let unusual = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(f64::NAN), Calcit::Number(-0.0)])));
    let decoded = decode_map(&numbers, &unusual).expect("valid non-finite number");
    assert!(crate::builtins::is_identical(&unusual, &decoded));

    let invalid = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(1.0), Calcit::Bool(false)])));
    assert_eq!(decode_map(&numbers, &invalid).unwrap_err().path, "$[1]");

    let option = option_enum();
    let optional_numbers = DataShapeGraph::from_nodes(
      0,
      vec![
        DataShapeNode::List(1),
        DataShapeNode::MapOption {
          nominal: option,
          nominal_path: None,
          inner: 2,
        },
        DataShapeNode::Number,
      ],
    )
    .unwrap();
    let converted = decode_map(&optional_numbers, &input).expect("raw numbers lift to Option");
    assert!(!crate::builtins::is_identical(&input, &converted));
    let Calcit::List(items) = converted else { panic!("expected list") };
    assert!(matches!(items.first(), Some(Calcit::Enum(_))));
  }

  fn option_enum() -> Arc<CalcitEnumDef> {
    let prototype = CalcitStructValue {
      struct_ref: Arc::new(CalcitStructDef {
        field_defaults: Default::default(),
        definition_ref: None,
        name: EdnTag::new("Option"),
        fields: Arc::new(vec![EdnTag::new("none"), EdnTag::new("some")]),
        declaration_fields: None,
        field_types: Arc::new(vec![
          Arc::new(CalcitTypeAnnotation::Dynamic),
          Arc::new(CalcitTypeAnnotation::Dynamic),
        ]),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      values: Arc::from([
        Calcit::List(Arc::new(CalcitList::default())),
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::Number(0.0)]))),
      ]),
    };
    Arc::new(CalcitEnumDef::from_struct(prototype).expect("option enum"))
  }

  #[test]
  fn closed_wire_decoder_rejects_foreign_and_malformed_nominal_values() {
    let shape = DataShapeGraph::from_nodes(0, vec![DataShapeNode::Number]).unwrap();
    let base = option_enum();
    let make = |ns: &str, tag: &str, extra: Vec<Calcit>| {
      Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Calcit::tag(tag)),
        extra: extra.into(),
        sum_type: Some(Arc::new((*base).clone().with_definition_ref(ns, "EdnValue"))),
      })
    };
    let foreign = make("another.namespace", "number", vec![Calcit::Number(7.0)]);
    assert!(decode_map(&shape, &foreign).is_err(), "a foreign enum must not be unwrapped");
    let malformed = make("calcit.core", "number", vec![Calcit::Bool(false)]);
    assert!(decode_map(&shape, &malformed).is_err(), "invalid wire payload must not be accepted");
  }

  #[test]
  fn dynamic_wire_map_decodes_nested_list_keys() {
    let nominal = Arc::new((*option_enum()).clone().with_definition_ref("calcit.core", "EdnValue"));
    let wire = |tag: &str, payload: Calcit| {
      Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Calcit::tag(tag)),
        extra: vec![payload].into(),
        sum_type: Some(nominal.clone()),
      })
    };
    let key = wire(
      "list",
      Calcit::from(vec![wire("number", Calcit::Number(1.0)), wire("number", Calcit::Number(2.0))]),
    );
    let mut entries = rpds::HashTrieMap::new_sync();
    entries.insert_mut(key, wire("number", Calcit::Number(3.0)));
    let input = wire("map", Calcit::Map(entries));
    let shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::Dynamic, "tests.edn").unwrap();
    let Calcit::Map(decoded) = decode_map(&shape, &input).expect("decode wire map") else {
      panic!("expected map");
    };
    let key = Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
    assert_eq!(decoded.get(&key), Some(&Calcit::Number(3.0)));
  }

  #[test]
  fn runtime_map_decode_validates_and_preserves_matching_struct_values() {
    let person = Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Person"),
      fields: Arc::new(vec![EdnTag::new("age"), EdnTag::new("name")]),
      declaration_fields: None,
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
        Arc::new(CalcitTypeAnnotation::String),
      ]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });
    let shape = DataShapeGraph::from_nodes(
      0,
      vec![
        DataShapeNode::Struct {
          nominal: person.clone(),
          nominal_path: None,
          type_args: Arc::from([Arc::new(CalcitTypeAnnotation::Number)]),
          fields: vec![(EdnTag::new("age"), 1), (EdnTag::new("name"), 2)],
        },
        DataShapeNode::Number,
        DataShapeNode::String,
      ],
    )
    .expect("person shape");
    let input = Calcit::Struct(CalcitStructValue::from_values(
      person.clone(),
      vec![Calcit::Number(30.0), Calcit::Str(Arc::from("Ada"))],
    ));

    let decoded = decode_map(&shape, &input).expect("matching nominal struct should decode");
    let Calcit::Struct(decoded) = decoded else {
      panic!("expected struct")
    };
    let Calcit::Struct(original) = input else { unreachable!() };
    assert!(
      Arc::ptr_eq(&original.values, &decoded.values),
      "unchanged struct payload should be retained"
    );
    assert!(Arc::ptr_eq(&person, &decoded.struct_ref));

    let wrong_payload = Calcit::Struct(CalcitStructValue::from_values(
      person.clone(),
      vec![Calcit::Str(Arc::from("thirty")), Calcit::Str(Arc::from("Ada"))],
    ));
    let error = decode_map(&shape, &wrong_payload).expect_err("wrong field payload must be rejected");
    assert_eq!(error.path, "$.age");

    let other_definition = Arc::new(person.as_ref().clone());
    let incompatible = Calcit::Struct(CalcitStructValue::from_values(
      other_definition,
      vec![Calcit::Number(30.0), Calcit::Str(Arc::from("Ada"))],
    ));
    let error = decode_map(&shape, &incompatible).expect_err("same-named but unrelated struct must be rejected");
    assert!(error.message.contains("expected nominal struct"));
  }

  #[test]
  fn runtime_map_decode_requires_fields_lifts_option_and_rejects_unknown_keys() {
    let response = Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::new("Response"),
      fields: Arc::new(vec![EdnTag::new("code"), EdnTag::new("message"), EdnTag::new("body")]),
      declaration_fields: None,
      field_types: Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Number),
        Arc::new(CalcitTypeAnnotation::Dynamic),
        Arc::new(CalcitTypeAnnotation::Dynamic),
      ]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    });
    let option = option_enum();
    let shape = DataShapeGraph::from_nodes(
      0,
      vec![
        DataShapeNode::Struct {
          nominal: response,
          nominal_path: None,
          type_args: Arc::from([]),
          fields: vec![(EdnTag::new("code"), 1), (EdnTag::new("message"), 2), (EdnTag::new("body"), 4)],
        },
        DataShapeNode::Number,
        DataShapeNode::MapOption {
          nominal: option.clone(),
          nominal_path: None,
          inner: 3,
        },
        DataShapeNode::String,
        DataShapeNode::Dynamic,
      ],
    )
    .expect("response shape");
    let raw = Calcit::Map(
      rpds::HashTrieMap::new_sync()
        .insert(Calcit::Tag(EdnTag::new("code")), Calcit::Number(200.0))
        .insert(Calcit::Tag(EdnTag::new("message")), Calcit::Str(Arc::from("ok")))
        .insert(Calcit::Tag(EdnTag::new("body")), Calcit::Map(Default::default())),
    );
    let decoded = decode_map(&shape, &raw).expect("decode response");
    let Calcit::Struct(response_value) = decoded else {
      panic!("expected response struct")
    };
    assert_eq!(response_value.values[0], Calcit::Number(200.0));
    assert!(
      matches!(&response_value.values[1], Calcit::Enum(value) if value.tag.as_ref() == &Calcit::Tag(EdnTag::new("some")) && value.sum_type.as_ref().is_some_and(|actual| Arc::ptr_eq(actual, &option)))
    );
    let no_message = Calcit::Map(
      rpds::HashTrieMap::new_sync()
        .insert(Calcit::Tag(EdnTag::new("code")), Calcit::Number(204.0))
        .insert(Calcit::Tag(EdnTag::new("body")), Calcit::Map(Default::default())),
    );
    let Calcit::Struct(no_message_value) = decode_map(&shape, &no_message).expect("decode missing Option") else {
      panic!("expected response struct")
    };
    assert!(
      matches!(&no_message_value.values[1], Calcit::Enum(value) if value.tag.as_ref() == &Calcit::Tag(EdnTag::new("none")) && value.extra.is_empty() && value.sum_type.as_ref().is_some_and(|actual| Arc::ptr_eq(actual, &option)))
    );
    let prewrapped = Calcit::Map(
      rpds::HashTrieMap::new_sync()
        .insert(Calcit::Tag(EdnTag::new("code")), Calcit::Number(201.0))
        .insert(
          Calcit::Tag(EdnTag::new("message")),
          Calcit::Enum(CalcitEnumValue {
            tag: Arc::new(Calcit::Tag(EdnTag::new("some"))),
            extra: vec![Calcit::Str(Arc::from("already"))].into(),
            sum_type: Some(option.clone()),
          }),
        )
        .insert(Calcit::Tag(EdnTag::new("body")), Calcit::Map(Default::default())),
    );
    let Calcit::Struct(prewrapped_value) = decode_map(&shape, &prewrapped).expect("decode Option") else {
      panic!("expected response struct")
    };
    assert!(
      matches!(&prewrapped_value.values[1], Calcit::Enum(value) if value.tag.as_ref() == &Calcit::Tag(EdnTag::new("some")) && value.extra[..] == [Calcit::Str(Arc::from("already"))] && value.sum_type.as_ref().is_some_and(|actual| Arc::ptr_eq(actual, &option)))
    );
    let missing = Calcit::Map(rpds::HashTrieMap::new_sync());
    assert!(
      decode_map(&shape, &missing)
        .expect_err("missing required code")
        .message
        .contains("missing required field :code")
    );
    let unknown = Calcit::Map(
      rpds::HashTrieMap::new_sync()
        .insert(Calcit::Tag(EdnTag::new("code")), Calcit::Number(200.0))
        .insert(Calcit::Tag(EdnTag::new("extra")), Calcit::Bool(true)),
    );
    assert!(
      decode_map(&shape, &unknown)
        .expect_err("unknown key")
        .message
        .contains("unknown field :extra")
    );
  }

  #[test]
  fn decodes_struct_fields_deeply_and_preserves_nominal_identity() {
    let person = person_struct();
    let shape =
      DataShapeGraph::build(&CalcitTypeAnnotation::Struct(person.clone(), Arc::new(vec![])), "tests.edn").expect("derive person shape");
    let input = cirru_edn::parse("%{} :Person (:age 23) (:name |Ada)").expect("parse edn");
    let decoded = decode(&shape, &input).expect("decode person");
    let Calcit::Struct(struct_value) = decoded else {
      panic!("expected struct");
    };
    assert!(Arc::ptr_eq(&struct_value.struct_ref, &person));
    assert_eq!(struct_value.values.as_ref(), &[Calcit::Number(23.0), Calcit::Str(Arc::from("Ada"))]);
  }

  #[test]
  fn reports_nested_field_path() {
    let person = person_struct();
    let target = CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Struct(person, Arc::new(vec![]))));
    let shape = DataShapeGraph::build(&target, "tests.edn").expect("derive list shape");
    let input = cirru_edn::parse("[] $ %{} :Person (:age |old) (:name |Ada)").expect("parse edn");
    let error = decode(&shape, &input).expect_err("age must fail");
    assert_eq!(error.path, "$[0].age");
    assert!(error.message.contains("expected number, got string"));
  }

  #[test]
  fn rejects_duplicate_struct_fields() {
    let person = person_struct();
    let shape =
      DataShapeGraph::build(&CalcitTypeAnnotation::Struct(person, Arc::new(vec![])), "tests.edn").expect("derive person shape");
    let input = cirru_edn::parse("%{} :Person (:age 23) (:age 24) (:name |Ada)").expect("parse duplicate fields");
    let error = decode(&shape, &input).expect_err("duplicate fields must fail");
    assert_eq!(error.path, "$");
    assert!(error.message.contains("duplicate fields [age]"), "unexpected error: {error}");
  }

  #[test]
  fn rejects_duplicate_decoded_set_values() {
    let target = CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Struct(person_struct(), Arc::new(vec![]))));
    let shape = DataShapeGraph::build(&target, "tests.edn").expect("derive person set shape");
    let input = cirru_edn::parse("#{} (%{} :Person (:age 23) (:name |Ada)) (%{} :Person (:name |Ada) (:age 23))")
      .expect("parse colliding set values");
    let error = decode(&shape, &input).expect_err("decoded set values must remain unique");
    assert_eq!(error.path, "$.item");
    assert_eq!(error.message, "duplicate decoded set value");
  }

  #[test]
  fn rejects_duplicate_decoded_map_keys() {
    let key = Arc::new(CalcitTypeAnnotation::Struct(person_struct(), Arc::new(vec![])));
    let target = CalcitTypeAnnotation::Map(key, Arc::new(CalcitTypeAnnotation::String));
    let shape = DataShapeGraph::build(&target, "tests.edn").expect("derive person map shape");
    let input = cirru_edn::parse("{} ((%{} :Person (:age 23) (:name |Ada)) |first) ((%{} :Person (:name |Ada) (:age 23)) |second)")
      .expect("parse colliding map keys");
    let error = decode(&shape, &input).expect_err("decoded map keys must remain unique");
    assert_eq!(error.path, "$.key");
    assert_eq!(error.message, "duplicate decoded map key");
  }

  #[test]
  fn decodes_unique_set_values_and_map_keys() {
    let person = Arc::new(CalcitTypeAnnotation::Struct(person_struct(), Arc::new(vec![])));
    let set_shape = DataShapeGraph::build(&CalcitTypeAnnotation::Set(person.clone()), "tests.edn").expect("derive person set shape");
    let set_input = cirru_edn::parse("#{} (%{} :Person (:age 23) (:name |Ada)) (%{} :Person (:age 24) (:name |Bob))")
      .expect("parse unique set values");
    let Calcit::Set(set) = decode(&set_shape, &set_input).expect("decode unique set values") else {
      panic!("expected set");
    };
    assert_eq!(set.size(), 2);

    let map_shape = DataShapeGraph::build(
      &CalcitTypeAnnotation::Map(person, Arc::new(CalcitTypeAnnotation::String)),
      "tests.edn",
    )
    .expect("derive person map shape");
    let map_input = cirru_edn::parse("{} ((%{} :Person (:age 23) (:name |Ada)) |first) ((%{} :Person (:age 24) (:name |Bob)) |second)")
      .expect("parse unique map keys");
    let Calcit::Map(map) = decode(&map_shape, &map_input).expect("decode unique map keys") else {
      panic!("expected map");
    };
    assert_eq!(map.size(), 2);
  }

  #[test]
  fn decodes_enum_and_checks_payload_arity() {
    let prototype = CalcitStructValue {
      struct_ref: Arc::new(CalcitStructDef {
        field_defaults: Default::default(),
        definition_ref: None,
        name: EdnTag::new("ResultText"),
        fields: Arc::new(vec![EdnTag::new("err"), EdnTag::new("ok")]),
        declaration_fields: None,
        field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone(), calcit::DYNAMIC_TYPE.clone()]),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        impls: vec![],
      }),
      values: Arc::from([
        Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("string")]))),
        Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
      ]),
    };
    let enum_def = Arc::new(CalcitEnumDef::from_struct(prototype).expect("enum prototype"));
    assert!(matches!(enum_def.variants(), [EnumVariant { .. }, EnumVariant { .. }]));
    let shape =
      DataShapeGraph::build(&CalcitTypeAnnotation::Enum(enum_def.clone(), Arc::new(vec![])), "tests.edn").expect("derive enum shape");
    let input = cirru_edn::parse("%:: :ResultText :err |oops").expect("parse edn");
    let decoded = decode(&shape, &input).expect("decode enum");
    let Calcit::Enum(enum_value) = decoded else {
      panic!("expected enum");
    };
    assert!(enum_value.sum_type.as_ref().is_some_and(|actual| Arc::ptr_eq(actual, &enum_def)));

    let invalid = cirru_edn::parse("%:: :ResultText :ok 1").expect("parse invalid enum");
    let error = decode(&shape, &invalid).expect_err("arity must fail");
    assert!(error.message.contains("expects 0 payload(s), got 1"));
  }

  #[test]
  fn runtime_enum_decoder_preserves_declaration_identity_across_arc_clones() {
    let anonymous = option_enum();
    let nominal = Arc::new((*anonymous).clone().with_definition_ref("tests.edn", "Option"));
    let shape = DataShapeGraph::build(&CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(vec![])), "tests.edn")
      .expect("derive named enum shape");
    let mut value = CalcitEnumValue {
      tag: Arc::new(Calcit::tag("none")),
      extra: vec![].into(),
      sum_type: Some(Arc::new((*nominal).clone())),
    };
    assert!(!Arc::ptr_eq(value.sum_type.as_ref().unwrap(), &nominal));
    let Calcit::Enum(decoded) = decode_map(&shape, &Calcit::Enum(value.clone())).expect("decode declaration clone") else {
      panic!("expected enum");
    };
    assert!(Arc::ptr_eq(&decoded.extra, &value.extra), "an unchanged enum value is retained");

    value.sum_type = Some(Arc::new((*nominal).clone().with_definition_ref("tests.other", "Option")));
    assert!(decode_map(&shape, &Calcit::Enum(value.clone())).is_err());

    let mut changed = nominal.to_struct_prototype();
    changed.values = Arc::from([
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("string")]))),
      Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("number")]))),
    ]);
    value.sum_type = Some(Arc::new(CalcitEnumDef::from_struct(changed).expect("changed declaration")));
    assert!(decode_map(&shape, &Calcit::Enum(value.clone())).is_err());

    let anonymous_shape = DataShapeGraph::build(&CalcitTypeAnnotation::Enum(anonymous.clone(), Arc::new(vec![])), "tests.edn")
      .expect("derive unbound enum shape");
    value.sum_type = Some(Arc::new((*anonymous).clone()));
    assert!(decode_map(&anonymous_shape, &Calcit::Enum(value)).is_err());
  }

  #[test]
  fn decode_map_accepts_ffi_resource_and_rejects_unmanaged_anyref_or_forged_values() {
    extern "C" fn release_stub(_handle: u64, _generation: u64) -> i32 {
      0
    }

    let shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::FfiResource, "tests.edn").expect("derive ffi-resource shape");
    let resource = Calcit::AnyRef(
      crate::wasm::ffi_abi::new_test_resource_anyref("decode_test_lib", 21, 3, release_stub).expect("create test resource"),
    );
    let decoded = decode_map(&shape, &resource).expect("decode genuine FfiResource");
    assert_eq!(decoded, resource);

    let plain_anyref = Calcit::AnyRef(cirru_edn::EdnAnyRef::new(String::from("unmanaged")));
    let err = decode_map(&shape, &plain_anyref).expect_err("unmanaged AnyRef must fail decode-map-as");
    assert!(err.message.contains("expected ffi-resource, got any-ref"), "err: {err}");

    let string_err = decode_map(&shape, &Calcit::new_str("token")).expect_err("string must fail decode-map-as");
    assert!(
      string_err.message.contains("expected ffi-resource, got string"),
      "err: {string_err}"
    );
  }

  #[test]
  fn decode_map_preserves_identity_for_unchanged_map_set_and_tuple() {
    use rpds::{HashTrieMap, HashTrieSet};

    let dynamic_map_shape = DataShapeGraph::build_open(
      &CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Dynamic), Arc::new(CalcitTypeAnnotation::Dynamic)),
      "tests.edn",
    )
    .expect("derive Map Dynamic Dynamic shape");
    let mut map_entries = HashTrieMap::new_sync();
    map_entries.insert_mut(Calcit::tag("key"), Calcit::Number(1.0));
    map_entries.insert_mut(Calcit::tag("nan"), Calcit::Number(f64::NAN));
    let raw_map = Calcit::Map(map_entries);
    let decoded_map = decode_map(&dynamic_map_shape, &raw_map).expect("decode unchanged Map Dynamic Dynamic");
    assert!(
      crate::builtins::is_identical(&raw_map, &decoded_map),
      "unchanged validated map must keep original identity"
    );

    let set_shape = DataShapeGraph::build_open(&CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::Number)), "tests.edn")
      .expect("derive Set Number shape");
    let mut set_items = HashTrieSet::new_sync();
    set_items.insert_mut(Calcit::Number(1.0));
    set_items.insert_mut(Calcit::Number(2.0));
    let raw_set = Calcit::Set(set_items);
    let decoded_set = decode_map(&set_shape, &raw_set).expect("decode unchanged Set Number");
    assert!(
      crate::builtins::is_identical(&raw_set, &decoded_set),
      "unchanged validated set must keep original identity"
    );

    let tuple_shape = DataShapeGraph::build_open(
      &CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Tag),
        Arc::new(CalcitTypeAnnotation::Number),
      ])),
      "tests.edn",
    )
    .expect("derive Tuple shape");
    let raw_tuple = Calcit::List(Arc::new(CalcitList::Vector(vec![Calcit::tag("k"), Calcit::Number(2.0)])));
    let decoded_tuple = decode_map(&tuple_shape, &raw_tuple).expect("decode unchanged Tuple");
    assert!(
      crate::builtins::is_identical(&raw_tuple, &decoded_tuple),
      "unchanged validated tuple must keep original identity"
    );

    let option_map_shape = DataShapeGraph::from_nodes(
      0,
      vec![
        DataShapeNode::Map { key: 1, value: 2 },
        DataShapeNode::Tag,
        DataShapeNode::MapOption {
          nominal: option_enum(),
          nominal_path: None,
          inner: 3,
        },
        DataShapeNode::Number,
      ],
    )
    .expect("derive Map Tag (Option Number) shape");
    let mut transform_entries = HashTrieMap::new_sync();
    transform_entries.insert_mut(Calcit::tag("key"), Calcit::Number(1.0));
    let raw_transform_map = Calcit::Map(transform_entries);
    let decoded_transform_map = decode_map(&option_map_shape, &raw_transform_map).expect("wrap raw value into Option");
    assert!(
      !crate::builtins::is_identical(&raw_transform_map, &decoded_transform_map),
      "transformed map value must allocate a new Map"
    );
  }

  #[test]
  fn map_option_preserves_nesting_limit_when_trying_nil_payload() {
    let shape = DataShapeGraph::from_nodes(
      0,
      vec![
        DataShapeNode::MapOption {
          nominal: option_enum(),
          nominal_path: None,
          inner: 1,
        },
        DataShapeNode::Nil,
      ],
    )
    .expect("Option Nil shape");
    let decoder = MapDecoder { shape: &shape };
    let at_limit = decoder
      .decode_node(0, &Calcit::Nil, "$", MAX_DECODE_DEPTH - 1)
      .expect("inner nil is within the budget");
    assert!(matches!(at_limit, Calcit::Enum(v) if v.tag.as_ref() == &Calcit::tag("some")));
    let error = decoder
      .decode_node(0, &Calcit::Nil, "$", MAX_DECODE_DEPTH)
      .expect_err("the inner nil depth limit must propagate");
    assert!(error.depth_exceeded);
  }

  #[test]
  fn union_with_option_member_decodes_raw_and_wire_nil_as_none_without_wrapping_plain_values() {
    let option_nominal = Arc::new((*option_enum()).clone().with_definition_ref("calcit.core", "Option"));
    let edn_nominal = Arc::new((*option_enum()).clone().with_definition_ref("calcit.core", "EdnValue"));
    let json_nominal = Arc::new((*option_enum()).clone().with_definition_ref("calcit.core", "JsonValue"));
    let shape = DataShapeGraph::from_nodes(
      0,
      vec![
        DataShapeNode::Union {
          name: Arc::from("OptOrStr"),
          nominal_path: None,
          members: vec![1, 3],
        },
        DataShapeNode::MapOption {
          nominal: option_nominal.clone(),
          nominal_path: Some((Arc::from("calcit.core"), Arc::from("Option"))),
          inner: 2,
        },
        DataShapeNode::Number,
        DataShapeNode::String,
      ],
    )
    .expect("union with Option shape");

    let expected_none = Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::tag("none")),
      extra: vec![].into(),
      sum_type: Some(option_nominal),
    });
    assert_eq!(decode_map(&shape, &Calcit::Nil).expect("raw nil -> None"), expected_none);

    let edn_nil = Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::tag("nil")),
      extra: vec![].into(),
      sum_type: Some(edn_nominal),
    });
    assert_eq!(decode_map(&shape, &edn_nil).expect("EdnValue :nil -> None"), expected_none);

    let json_null = Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::tag("null")),
      extra: vec![].into(),
      sum_type: Some(json_nominal),
    });
    assert_eq!(decode_map(&shape, &json_null).expect("JsonValue :null -> None"), expected_none);

    assert!(
      decode_map(&shape, &Calcit::Number(7.0)).is_err(),
      "plain non-nil Number must not implicitly wrap into Option inside a union"
    );
  }
}
