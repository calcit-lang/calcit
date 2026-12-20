//! 1-step typed JSON codecs (`try-parse-json-as` / `format-json-as`) backed by `DataShapeGraph`.

use std::sync::Arc;

use cirru_edn::EdnTag;
use serde_json::{Map, Number, Value};

use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode, DataShapeValueError};
use crate::calcit::{CORE_NS, Calcit, CalcitEnumDef, CalcitEnumValue, CalcitList, CalcitStructValue};
use crate::util::number::is_integer;

const MAX_JSON_CODEC_DEPTH: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JsonCodecError {
  pub(crate) path: String,
  pub(crate) message: String,
  pub(crate) depth_exceeded: bool,
}

impl JsonCodecError {
  fn at(path: impl Into<String>, message: impl Into<String>) -> Self {
    Self {
      path: path.into(),
      message: message.into(),
      depth_exceeded: false,
    }
  }

  fn depth_limit(path: impl Into<String>) -> Self {
    Self {
      path: path.into(),
      message: format!("JSON codec nesting exceeds {MAX_JSON_CODEC_DEPTH}"),
      depth_exceeded: true,
    }
  }
}

impl std::fmt::Display for JsonCodecError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "JSON codec failed at {}: {}", self.path, self.message)
  }
}

fn json_value_kind(value: &Value) -> &'static str {
  match value {
    Value::Null => "null",
    Value::Bool(_) => "bool",
    Value::Number(_) => "number",
    Value::String(_) => "string",
    Value::Array(_) => "array",
    Value::Object(_) => "object",
  }
}

fn is_core_json_value_enum(nominal: &CalcitEnumDef, nominal_path: &Option<(Arc<str>, Arc<str>)>) -> bool {
  if let Some((ns, def)) = nominal_path {
    return ns.as_ref() == CORE_NS && def.as_ref() == "JsonValue";
  }
  nominal.definition_ref().map(AsRef::as_ref) == Some("calcit.core/JsonValue")
}

/// Parse a JSON string and strictly decode it against `shape`.
pub(crate) fn parse_json_as(shape: &DataShapeGraph, text: &str) -> Result<Calcit, JsonCodecError> {
  let raw: Value = serde_json::from_str(text).map_err(|err| JsonCodecError::at("$", format!("invalid JSON syntax: {err}")))?;
  let value = JsonDecoder { shape }.decode_node(shape.root, &raw, "$", 0)?;
  if cfg!(debug_assertions) {
    shape
      .validate_value(&value)
      .map_err(|err| JsonCodecError::at(err.path, format!("internal JSON decoder invariant failed: {}", err.message)))?;
  }
  Ok(value)
}

/// Validate `input` against `shape` and format it as a JSON string.
pub(crate) fn format_json_as(shape: &DataShapeGraph, input: &Calcit) -> Result<String, DataShapeValueError> {
  shape.validate_value(input)?;
  let json = JsonEncoder { shape }.encode_node(shape.root, input, "$", 0)?;
  serde_json::to_string(&json).map_err(|err| DataShapeValueError::at("$", format!("failed to serialize JSON: {err}")))
}

struct JsonDecoder<'a> {
  shape: &'a DataShapeGraph,
}

impl JsonDecoder<'_> {
  fn decode_node(&self, node_id: usize, input: &Value, path: &str, depth: usize) -> Result<Calcit, JsonCodecError> {
    if depth > MAX_JSON_CODEC_DEPTH {
      return Err(JsonCodecError::depth_limit(path));
    }
    let Some(node) = self.shape.nodes.get(node_id) else {
      return Err(JsonCodecError::at(path, format!("invalid data shape node #{node_id}")));
    };
    match node {
      DataShapeNode::Nil => match input {
        Value::Null => Ok(Calcit::Nil),
        _ => Err(JsonCodecError::at(path, format!("expected null, got {}", json_value_kind(input)))),
      },
      DataShapeNode::Bool => match input {
        Value::Bool(flag) => Ok(Calcit::Bool(*flag)),
        _ => Err(JsonCodecError::at(path, format!("expected bool, got {}", json_value_kind(input)))),
      },
      DataShapeNode::Number => match input {
        Value::Number(num) => {
          let n = num
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| JsonCodecError::at(path, format!("JSON number cannot fit into calcit number: {num}")))?;
          Ok(Calcit::Number(n))
        }
        _ => Err(JsonCodecError::at(path, format!("expected number, got {}", json_value_kind(input)))),
      },
      DataShapeNode::Numeric(kind) => match input {
        Value::Number(num) => {
          let n = num
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| JsonCodecError::at(path, format!("JSON number cannot fit into {}: {num}", kind.canonical_name())))?;
          if kind.accepts(n) {
            Ok(Calcit::Number(n))
          } else {
            Err(JsonCodecError::at(
              path,
              format!("number {n} does not fit {}", kind.canonical_name()),
            ))
          }
        }
        _ => Err(JsonCodecError::at(
          path,
          format!("expected {}, got {}", kind.canonical_name(), json_value_kind(input)),
        )),
      },
      DataShapeNode::String => match input {
        Value::String(s) => Ok(Calcit::new_str(s.clone())),
        _ => Err(JsonCodecError::at(path, format!("expected string, got {}", json_value_kind(input)))),
      },
      DataShapeNode::Tag => match input {
        Value::String(s) => Ok(Calcit::tag(s)),
        _ => Err(JsonCodecError::at(
          path,
          format!("expected tag string, got {}", json_value_kind(input)),
        )),
      },
      DataShapeNode::MapOption { nominal, inner, .. } => {
        if matches!(input, Value::Null) {
          return Ok(Calcit::Enum(CalcitEnumValue {
            tag: Arc::new(Calcit::Tag(EdnTag::new("none"))),
            extra: vec![].into(),
            sum_type: Some(nominal.clone()),
          }));
        }
        let payload = self.decode_node(*inner, input, path, depth + 1)?;
        Ok(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::Tag(EdnTag::new("some"))),
          extra: vec![payload].into(),
          sum_type: Some(nominal.clone()),
        }))
      }
      DataShapeNode::List(inner) => {
        let Value::Array(items) = input else {
          return Err(JsonCodecError::at(
            path,
            format!("expected array for list, got {}", json_value_kind(input)),
          ));
        };
        let mut values = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
          values.push(self.decode_node(*inner, item, &format!("{path}[{idx}]"), depth + 1)?);
        }
        Ok(Calcit::List(Arc::new(CalcitList::Vector(values))))
      }
      DataShapeNode::Tuple(slots) => {
        let Value::Array(items) = input else {
          return Err(JsonCodecError::at(
            path,
            format!("expected array for tuple, got {}", json_value_kind(input)),
          ));
        };
        if items.len() != slots.len() {
          return Err(JsonCodecError::at(
            path,
            format!("expected tuple of {} items, got {}", slots.len(), items.len()),
          ));
        }
        let mut values = Vec::with_capacity(items.len());
        for (idx, (slot, item)) in slots.iter().zip(items.iter()).enumerate() {
          values.push(self.decode_node(*slot, item, &format!("{path}[{idx}]"), depth + 1)?);
        }
        Ok(Calcit::List(Arc::new(CalcitList::Vector(values))))
      }
      DataShapeNode::Set(inner) => {
        let Value::Array(items) = input else {
          return Err(JsonCodecError::at(
            path,
            format!("expected array for set, got {}", json_value_kind(input)),
          ));
        };
        let mut values = rpds::HashTrieSet::new_sync();
        for (idx, item) in items.iter().enumerate() {
          let decoded = self.decode_node(*inner, item, &format!("{path}[{idx}]"), depth + 1)?;
          if values.contains(&decoded) {
            return Err(JsonCodecError::at(path, "duplicate decoded set value"));
          }
          values.insert_mut(decoded);
        }
        Ok(Calcit::Set(values))
      }
      DataShapeNode::Map { key, value } => {
        let Value::Object(entries) = input else {
          return Err(JsonCodecError::at(
            path,
            format!("expected object for map, got {}", json_value_kind(input)),
          ));
        };
        let key_node = self.shape.nodes.get(*key);
        let mut values = rpds::HashTrieMap::new_sync();
        for (k, v) in entries {
          let decoded_key = match key_node {
            Some(DataShapeNode::String) => Calcit::new_str(k.clone()),
            Some(DataShapeNode::Tag) => Calcit::tag(k),
            _ => {
              return Err(JsonCodecError::at(path, "JSON object keys must be String or Tag"));
            }
          };
          let decoded_value = self.decode_node(*value, v, &format!("{path}.{k}"), depth + 1)?;
          values.insert_mut(decoded_key, decoded_value);
        }
        Ok(Calcit::Map(values))
      }
      DataShapeNode::Struct { nominal, fields, .. } => {
        let Value::Object(entries) = input else {
          return Err(JsonCodecError::at(
            path,
            format!("expected object for struct :{}, got {}", nominal.name, json_value_kind(input)),
          ));
        };
        for key in entries.keys() {
          if !fields.iter().any(|(field, _)| field.ref_str() == key) {
            return Err(JsonCodecError::at(
              path,
              format!("struct :{} has unknown field :{key}", nominal.name),
            ));
          }
        }
        let mut values = Vec::with_capacity(fields.len());
        for (idx, (field, child)) in fields.iter().enumerate() {
          match (entries.get(field.ref_str()), self.shape.nodes.get(*child)) {
            (Some(raw_val), _) => {
              values.push(self.decode_node(*child, raw_val, &format!("{path}.{}", field.ref_str()), depth + 1)?);
            }
            (None, Some(DataShapeNode::MapOption { nominal: opt_nom, .. })) => {
              values.push(Calcit::Enum(CalcitEnumValue {
                tag: Arc::new(Calcit::Tag(EdnTag::new("none"))),
                extra: vec![].into(),
                sum_type: Some(opt_nom.clone()),
              }));
            }
            (None, _) => {
              if let Some(default_val) = nominal.field_default(idx) {
                values.push(default_val.clone());
              } else {
                return Err(JsonCodecError::at(
                  path,
                  format!("struct :{} is missing required field :{}", nominal.name, field.ref_str()),
                ));
              }
            }
          }
        }
        Ok(Calcit::Struct(CalcitStructValue::from_values(nominal.clone(), values)))
      }
      DataShapeNode::Enum {
        nominal,
        nominal_path,
        variants,
        ..
      } => {
        if is_core_json_value_enum(nominal, nominal_path) {
          return decode_json_to_json_value(nominal, input, path, depth);
        }
        match input {
          Value::String(tag_str) => {
            let Some((tag, payload_nodes)) = variants.iter().find(|(candidate, _)| candidate.ref_str() == tag_str) else {
              return Err(JsonCodecError::at(
                path,
                format!("enum :{} has no variant :{tag_str}", nominal.name()),
              ));
            };
            if !payload_nodes.is_empty() {
              return Err(JsonCodecError::at(
                path,
                format!(
                  "enum :{} variant :{tag_str} expects {} payload(s), got 0",
                  nominal.name(),
                  payload_nodes.len()
                ),
              ));
            }
            Ok(Calcit::Enum(CalcitEnumValue {
              tag: Arc::new(Calcit::Tag(tag.clone())),
              extra: vec![].into(),
              sum_type: Some(nominal.clone()),
            }))
          }
          Value::Array(items) => {
            let Some(Value::String(tag_str)) = items.first() else {
              return Err(JsonCodecError::at(
                path,
                format!("enum :{} array must start with a variant tag string", nominal.name()),
              ));
            };
            let Some((tag, payload_nodes)) = variants.iter().find(|(candidate, _)| candidate.ref_str() == tag_str) else {
              return Err(JsonCodecError::at(
                path,
                format!("enum :{} has no variant :{tag_str}", nominal.name()),
              ));
            };
            let expected_len = 1 + payload_nodes.len();
            if items.len() != expected_len {
              return Err(JsonCodecError::at(
                path,
                format!(
                  "enum :{} variant :{tag_str} expects {} payload(s), got {}",
                  nominal.name(),
                  payload_nodes.len(),
                  items.len().saturating_sub(1)
                ),
              ));
            }
            let mut values = Vec::with_capacity(payload_nodes.len());
            for (idx, (payload_node, item)) in payload_nodes.iter().zip(items.iter().skip(1)).enumerate() {
              values.push(self.decode_node(*payload_node, item, &format!("{path}.payload[{idx}]"), depth + 1)?);
            }
            Ok(Calcit::Enum(CalcitEnumValue {
              tag: Arc::new(Calcit::Tag(tag.clone())),
              extra: values.into(),
              sum_type: Some(nominal.clone()),
            }))
          }
          _ => Err(JsonCodecError::at(
            path,
            format!(
              "expected string or array for enum :{}, got {}",
              nominal.name(),
              json_value_kind(input)
            ),
          )),
        }
      }
      DataShapeNode::Union { name, members, .. } => {
        let mut first_error = None;
        for member in members {
          match self.decode_node(*member, input, path, depth + 1) {
            Ok(value) => return Ok(value),
            Err(error) if error.depth_exceeded => return Err(error),
            Err(error) => {
              first_error.get_or_insert(error);
            }
          }
        }
        Err(first_error.unwrap_or_else(|| JsonCodecError::at(path, format!("value did not match any union arm of {name}"))))
      }
      DataShapeNode::Dynamic
      | DataShapeNode::Unit
      | DataShapeNode::Symbol
      | DataShapeNode::Buffer
      | DataShapeNode::CirruQuote
      | DataShapeNode::FfiResource
      | DataShapeNode::Ref(_) => Err(JsonCodecError::at(
        path,
        format!("{} is not supported by typed JSON codecs", node.expected_kind()),
      )),
    }
  }
}

fn decode_json_to_json_value(nominal: &Arc<CalcitEnumDef>, value: &Value, path: &str, depth: usize) -> Result<Calcit, JsonCodecError> {
  if depth > MAX_JSON_CODEC_DEPTH {
    return Err(JsonCodecError::depth_limit(path));
  }
  let make = |tag: &str, extra: Vec<Calcit>| {
    Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::Tag(EdnTag::new(tag))),
      extra: extra.into(),
      sum_type: Some(nominal.clone()),
    })
  };
  match value {
    Value::Null => Ok(make("null", vec![])),
    Value::Bool(flag) => Ok(make("bool", vec![Calcit::Bool(*flag)])),
    Value::Number(num) => {
      let n = num
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| JsonCodecError::at(path, format!("JSON number cannot fit into calcit number: {num}")))?;
      Ok(make("number", vec![Calcit::Number(n)]))
    }
    Value::String(s) => Ok(make("string", vec![Calcit::new_str(s.clone())])),
    Value::Array(items) => {
      let mut values = Vec::with_capacity(items.len());
      for (idx, item) in items.iter().enumerate() {
        values.push(decode_json_to_json_value(nominal, item, &format!("{path}[{idx}]"), depth + 1)?);
      }
      Ok(make("array", vec![Calcit::from(values)]))
    }
    Value::Object(entries) => {
      let mut map = rpds::HashTrieMap::new_sync();
      for (k, v) in entries {
        map.insert_mut(
          Calcit::new_str(k.clone()),
          decode_json_to_json_value(nominal, v, &format!("{path}.{k}"), depth + 1)?,
        );
      }
      Ok(make("object", vec![Calcit::Map(map)]))
    }
  }
}

struct JsonEncoder<'a> {
  shape: &'a DataShapeGraph,
}

impl JsonEncoder<'_> {
  fn encode_node(&self, node_id: usize, input: &Calcit, path: &str, depth: usize) -> Result<Value, DataShapeValueError> {
    if depth > MAX_JSON_CODEC_DEPTH {
      return Err(DataShapeValueError::at(
        path,
        format!("JSON encode nesting exceeds {MAX_JSON_CODEC_DEPTH}"),
      ));
    }
    let Some(node) = self.shape.nodes.get(node_id) else {
      return Err(DataShapeValueError::at(path, format!("invalid data shape node #{node_id}")));
    };
    match (node, input) {
      (DataShapeNode::Nil, Calcit::Nil) => Ok(Value::Null),
      (DataShapeNode::Bool, Calcit::Bool(flag)) => Ok(Value::Bool(*flag)),
      (DataShapeNode::Number | DataShapeNode::Numeric(_), Calcit::Number(n)) => encode_json_number(*n, path),
      (DataShapeNode::String, Calcit::Str(s)) => Ok(Value::String(s.to_string())),
      (DataShapeNode::Tag, Calcit::Tag(t)) => Ok(Value::String(t.ref_str().to_owned())),
      (DataShapeNode::MapOption { inner, .. }, Calcit::Enum(opt)) => match opt.extra.as_ref() {
        [] => Ok(Value::Null),
        [item] => self.encode_node(*inner, item, path, depth + 1),
        _ => Err(DataShapeValueError::at(path, "invalid Option payload arity")),
      },
      (DataShapeNode::List(inner), Calcit::List(items)) => {
        let mut values = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
          values.push(self.encode_node(*inner, item, &format!("{path}[{idx}]"), depth + 1)?);
        }
        Ok(Value::Array(values))
      }
      (DataShapeNode::Tuple(slots), Calcit::List(items)) => {
        let mut values = Vec::with_capacity(items.len());
        for (idx, (slot, item)) in slots.iter().zip(items.iter()).enumerate() {
          values.push(self.encode_node(*slot, item, &format!("{path}[{idx}]"), depth + 1)?);
        }
        Ok(Value::Array(values))
      }
      (DataShapeNode::Set(inner), Calcit::Set(items)) => {
        let mut values = Vec::with_capacity(items.size());
        for item in items {
          values.push(self.encode_node(*inner, item, &format!("{path}.item"), depth + 1)?);
        }
        Ok(Value::Array(values))
      }
      (DataShapeNode::Map { key, value }, Calcit::Map(entries)) => {
        let key_node = self.shape.nodes.get(*key);
        let mut obj = Map::with_capacity(entries.size());
        for (k, v) in entries {
          let key_str = match (key_node, k) {
            (Some(DataShapeNode::String), Calcit::Str(s)) => s.to_string(),
            (Some(DataShapeNode::Tag), Calcit::Tag(t)) => t.ref_str().to_owned(),
            _ => {
              return Err(DataShapeValueError::at(path, "JSON object keys must be String or Tag"));
            }
          };
          let encoded_v = self.encode_node(*value, v, &format!("{path}.{key_str}"), depth + 1)?;
          obj.insert(key_str, encoded_v);
        }
        Ok(Value::Object(obj))
      }
      (DataShapeNode::Struct { fields, .. }, Calcit::Struct(actual)) => {
        let mut obj = Map::with_capacity(fields.len());
        for ((field, child), item) in fields.iter().zip(actual.values.iter()) {
          let encoded = self.encode_node(*child, item, &format!("{path}.{}", field.ref_str()), depth + 1)?;
          obj.insert(field.ref_str().to_owned(), encoded);
        }
        Ok(Value::Object(obj))
      }
      (
        DataShapeNode::Enum {
          nominal,
          nominal_path,
          variants,
          ..
        },
        Calcit::Enum(enum_value),
      ) => {
        if is_core_json_value_enum(nominal, nominal_path) {
          return encode_json_value_enum(enum_value, path, depth);
        }
        let Calcit::Tag(tag) = enum_value.tag.as_ref() else {
          return Err(DataShapeValueError::at(path, "enum variant is not a tag"));
        };
        let payload_nodes = variants
          .iter()
          .find(|(candidate, _)| candidate == tag)
          .map(|(_, nodes)| nodes)
          .ok_or_else(|| DataShapeValueError::at(path, format!("unknown enum variant :{tag}")))?;
        if payload_nodes.is_empty() {
          return Ok(Value::String(tag.ref_str().to_owned()));
        }
        let mut arr = Vec::with_capacity(1 + payload_nodes.len());
        arr.push(Value::String(tag.ref_str().to_owned()));
        for (idx, (payload, item)) in payload_nodes.iter().zip(enum_value.extra.iter()).enumerate() {
          arr.push(self.encode_node(*payload, item, &format!("{path}.payload[{idx}]"), depth + 1)?);
        }
        Ok(Value::Array(arr))
      }
      (DataShapeNode::Union { members, .. }, _) => {
        let member = self
          .shape
          .union_candidates(members, input, false)
          .into_iter()
          .find(|member| self.shape.validate_node_value(*member, input, path, depth + 1).is_ok())
          .ok_or_else(|| DataShapeValueError::at(path, "value matches no union member"))?;
        self.encode_node(member, input, path, depth + 1)
      }
      _ => Err(DataShapeValueError::at(
        path,
        format!("value does not match JSON data shape {}", node.expected_kind()),
      )),
    }
  }
}

fn encode_json_value_enum(enum_value: &CalcitEnumValue, path: &str, depth: usize) -> Result<Value, DataShapeValueError> {
  if depth > MAX_JSON_CODEC_DEPTH {
    return Err(DataShapeValueError::at(
      path,
      format!("JSON encode nesting exceeds {MAX_JSON_CODEC_DEPTH}"),
    ));
  }
  let Calcit::Tag(tag) = enum_value.tag.as_ref() else {
    return Err(DataShapeValueError::at(path, "JsonValue variant is not a tag"));
  };
  match (tag.ref_str(), enum_value.extra.as_ref()) {
    ("null", []) => Ok(Value::Null),
    ("bool", [Calcit::Bool(b)]) => Ok(Value::Bool(*b)),
    ("number", [Calcit::Number(n)]) => encode_json_number(*n, path),
    ("string", [Calcit::Str(s)]) => Ok(Value::String(s.to_string())),
    ("array", [Calcit::List(items)]) => {
      let mut out = Vec::with_capacity(items.len());
      for (idx, item) in items.iter().enumerate() {
        let Calcit::Enum(ev) = item else {
          return Err(DataShapeValueError::at(format!("{path}[{idx}]"), "expected JsonValue element"));
        };
        out.push(encode_json_value_enum(ev, &format!("{path}[{idx}]"), depth + 1)?);
      }
      Ok(Value::Array(out))
    }
    ("object", [Calcit::Map(entries)]) => {
      let mut out = Map::with_capacity(entries.size());
      for (k, v) in entries {
        let Calcit::Str(ks) = k else {
          return Err(DataShapeValueError::at(path, "JsonValue object key must be String"));
        };
        let Calcit::Enum(ev) = v else {
          return Err(DataShapeValueError::at(format!("{path}.{ks}"), "expected JsonValue value"));
        };
        out.insert(ks.to_string(), encode_json_value_enum(ev, &format!("{path}.{ks}"), depth + 1)?);
      }
      Ok(Value::Object(out))
    }
    _ => Err(DataShapeValueError::at(path, format!("invalid JsonValue :{tag} payload"))),
  }
}

fn encode_json_number(number: f64, path: &str) -> Result<Value, DataShapeValueError> {
  if !number.is_finite() {
    return Err(DataShapeValueError::at(
      path,
      format!("format-json-as cannot encode non-finite number: {number}"),
    ));
  }
  if is_integer(number) {
    if number >= i64::MIN as f64 && number <= i64::MAX as f64 {
      return Ok(Value::Number(Number::from(number as i64)));
    }
    if number >= 0.0 && number <= u64::MAX as f64 {
      return Ok(Value::Number(Number::from(number as u64)));
    }
  }
  Number::from_f64(number)
    .map(Value::Number)
    .ok_or_else(|| DataShapeValueError::at(path, format!("format-json-as cannot encode number: {number}")))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::CalcitTypeAnnotation;

  #[test]
  fn build_for_json_rejects_unrepresentable_shapes() {
    let cases = [
      ("Dynamic", CalcitTypeAnnotation::Dynamic),
      ("Unit", CalcitTypeAnnotation::Unit),
      ("Symbol", CalcitTypeAnnotation::Symbol),
      ("Buffer", CalcitTypeAnnotation::Buffer),
      ("CirruQuote", CalcitTypeAnnotation::CirruQuote),
      (
        "Ref",
        CalcitTypeAnnotation::Ref(Arc::new(CalcitTypeAnnotation::Number), Default::default()),
      ),
      (
        "Map Number String",
        CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)),
      ),
    ];
    for (label, ty) in cases {
      let err = DataShapeGraph::build_for_json(&ty, CORE_NS).expect_err(&format!("{label} should be rejected"));
      assert!(!err.to_string().is_empty(), "{label} error should have a message");
    }
  }

  #[test]
  fn format_json_as_rejects_non_finite_numbers() {
    let shape = DataShapeGraph::build_for_json(&CalcitTypeAnnotation::Number, CORE_NS).expect("number shape");
    assert!(format_json_as(&shape, &Calcit::Number(f64::NAN)).is_err());
    assert!(format_json_as(&shape, &Calcit::Number(f64::INFINITY)).is_err());
    assert!(format_json_as(&shape, &Calcit::Number(f64::NEG_INFINITY)).is_err());
  }

  #[test]
  fn parse_and_format_json_roundtrip_primitives_and_collections() {
    let list_shape =
      DataShapeGraph::build_for_json(&CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)), CORE_NS).expect("list shape");
    let list_val = Calcit::from(vec![Calcit::Number(1.0), Calcit::Number(2.5), Calcit::Number(-3.0)]);
    let wire = format_json_as(&list_shape, &list_val).expect("format list");
    assert_eq!(wire, "[1,2.5,-3]");
    assert_eq!(parse_json_as(&list_shape, &wire).expect("parse list"), list_val);

    let tag_map_shape = DataShapeGraph::build_for_json(
      &CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), Arc::new(CalcitTypeAnnotation::Bool)),
      CORE_NS,
    )
    .expect("tag map shape");
    let mut map = rpds::HashTrieMap::new_sync();
    map.insert_mut(Calcit::tag("ok"), Calcit::Bool(true));
    let map_val = Calcit::Map(map);
    let map_wire = format_json_as(&tag_map_shape, &map_val).expect("format tag map");
    assert_eq!(map_wire, r#"{"ok":true}"#);
    assert_eq!(parse_json_as(&tag_map_shape, &map_wire).expect("parse tag map"), map_val);

    let set_shape =
      DataShapeGraph::build_for_json(&CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::String)), CORE_NS).expect("set shape");
    assert!(
      parse_json_as(&set_shape, r#"["a","a"]"#).is_err(),
      "duplicate set items must be rejected"
    );
  }
}
