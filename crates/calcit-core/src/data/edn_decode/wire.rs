use std::sync::Arc;

use crate::calcit::{self, Calcit};

use super::{EdnDecodeError, MAX_DECODE_DEPTH};

/// Unwrap one layer of a canonical closed wire value, preserving nested values
/// for the target shape to validate. Other nominal enums are never converted.
pub(super) fn unwrap_wire_shallow(value: &Calcit, path: &str) -> Result<Option<Calcit>, EdnDecodeError> {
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

pub(super) fn unwrap_wire_deep(value: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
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
