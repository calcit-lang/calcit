mod edn_decoder;
mod map_decoder;
#[cfg(test)]
mod tests;
mod wire;

use std::fmt;
use std::sync::Arc;

use cirru_edn::Edn;

use crate::calcit::data_shape::DataShapeGraph;
use crate::calcit::{Calcit, CalcitEnumDef, CalcitEnumValue};

use edn_decoder::Decoder;
use map_decoder::MapDecoder;

pub(super) const MAX_DECODE_DEPTH: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EdnDecodeError {
  pub(crate) path: String,
  pub(crate) message: String,
  pub(super) depth_exceeded: bool,
}

impl EdnDecodeError {
  pub(super) fn at(path: &str, message: impl Into<String>) -> Self {
    Self {
      path: path.to_owned(),
      message: message.into(),
      depth_exceeded: false,
    }
  }

  pub(super) fn depth_limit(path: &str) -> Self {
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
  let value = Decoder::new(shape).decode_node(shape.root, input, "$", 0)?;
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
  let value = MapDecoder::new(shape).decode_node(shape.root, input, "$", 0)?;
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
  MapDecoder::new(shape).decode_node(node_id, input, "$", depth)
}

pub(super) fn is_core_edn_value_enum(nominal: &CalcitEnumDef, nominal_path: &Option<(Arc<str>, Arc<str>)>) -> bool {
  nominal_path
    .as_ref()
    .is_some_and(|(ns, def)| ns.as_ref() == "calcit.core" && def.as_ref() == "EdnValue")
    || nominal.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/EdnValue")
}

pub(super) fn make_edn_value(nominal: &Arc<CalcitEnumDef>, tag: &str, extra: Vec<Calcit>) -> Calcit {
  Calcit::Enum(CalcitEnumValue {
    tag: Arc::new(Calcit::tag(tag)),
    extra: extra.into(),
    sum_type: Some(nominal.clone()),
  })
}

pub(super) fn tuple_length_error(path: &str, expected: usize, actual: usize) -> EdnDecodeError {
  EdnDecodeError::at(path, format!("expected tuple of {expected} items, got {actual}"))
}
