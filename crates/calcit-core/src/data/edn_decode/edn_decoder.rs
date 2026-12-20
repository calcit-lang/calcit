use std::collections::HashSet;
use std::sync::Arc;

use cirru_edn::{Edn, EdnEnumView, EdnStructView, EdnTag};

use crate::builtins::quick_build_atom;
use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::{self, Calcit, CalcitEnumDef, CalcitEnumValue, CalcitList, CalcitStructDef, CalcitStructValue};

use super::{EdnDecodeError, MAX_DECODE_DEPTH, is_core_edn_value_enum, make_edn_value, tuple_length_error};

pub(super) struct Decoder<'a> {
  pub(super) shape: &'a DataShapeGraph,
}

impl Decoder<'_> {
  pub(super) fn decode_node(&self, node_id: usize, input: &Edn, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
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
      DataShapeNode::Struct { nominal, fields, .. } => self.decode_struct(nominal, fields, input, path, depth),
      DataShapeNode::Enum {
        nominal,
        nominal_path,
        variants,
        ..
      } => self.decode_enum(node_id, nominal, nominal_path, variants, input, path, depth),
    }
  }

  fn decode_struct(
    &self,
    nominal: &Arc<CalcitStructDef>,
    fields: &[(EdnTag, usize)],
    input: &Edn,
    path: &str,
    depth: usize,
  ) -> Result<Calcit, EdnDecodeError> {
    match input {
      Edn::Struct(EdnStructView { name, pairs }) => {
        if name.as_ref() != nominal.name.ref_str() {
          return Err(EdnDecodeError::at(
            path,
            format!("expected struct {}, got struct {name}", nominal.name),
          ));
        }

        let expected_names: HashSet<&str> = fields.iter().map(|(field, _)| field.ref_str()).collect();
        let required_names: HashSet<&str> = fields
          .iter()
          .enumerate()
          .filter_map(|(idx, (field, _))| nominal.field_default(idx).is_none().then_some(field.ref_str()))
          .collect();
        let actual_names: HashSet<&str> = pairs.iter().map(|(field, _)| field.ref_str()).collect();
        if actual_names.len() != pairs.len() {
          let duplicates = sorted_duplicate_names(pairs.iter().map(|(field, _)| field.ref_str()));
          return Err(EdnDecodeError::at(
            path,
            format!("struct :{} has duplicate fields [{}]", nominal.name, duplicates.join(", ")),
          ));
        }
        let missing = sorted_name_diff(&required_names, &actual_names);
        let unknown = sorted_name_diff(&actual_names, &expected_names);
        if !missing.is_empty() || !unknown.is_empty() {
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
        for (idx, (field, field_node)) in fields.iter().enumerate() {
          if let Some((_, raw_value)) = pairs.iter().find(|(candidate, _)| candidate == field) {
            values.push(self.decode_node(*field_node, raw_value, &format!("{path}.{}", field.ref_str()), depth + 1)?);
          } else if let Some(default_val) = nominal.field_default(idx) {
            values.push(default_val.clone());
          } else {
            unreachable!("required struct fields were checked");
          }
        }
        Ok(Calcit::Struct(CalcitStructValue::from_values(nominal.clone(), values)))
      }
      _ => Err(kind_mismatch(path, &format!("struct :{}", nominal.name), input)),
    }
  }

  #[allow(clippy::too_many_arguments)]
  fn decode_enum(
    &self,
    node_id: usize,
    nominal: &Arc<CalcitEnumDef>,
    nominal_path: &Option<(Arc<str>, Arc<str>)>,
    variants: &[(EdnTag, Vec<usize>)],
    input: &Edn,
    path: &str,
    depth: usize,
  ) -> Result<Calcit, EdnDecodeError> {
    let is_edn_value = is_core_edn_value_enum(nominal, nominal_path);
    match input {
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
        if is_edn_value
          && variant_tag.ref_str() == "number"
          && let Some(Calcit::Number(n)) = values.first()
          && !n.is_finite()
        {
          return Err(EdnDecodeError::at(path, format!("EdnValue number must be finite, got {n}")));
        }
        Ok(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::Tag(variant_tag.clone())),
          extra: values.into(),
          sum_type: Some(nominal.clone()),
        }))
      }
      _ if is_edn_value => self.decode_plain_edn_to_edn_value(node_id, nominal, input, path, depth),
      _ => Err(kind_mismatch(path, &format!("enum :{}", nominal.name()), input)),
    }
  }

  fn decode_plain_edn_to_edn_value(
    &self,
    node_id: usize,
    nominal: &Arc<CalcitEnumDef>,
    input: &Edn,
    path: &str,
    depth: usize,
  ) -> Result<Calcit, EdnDecodeError> {
    match input {
      Edn::Nil => Ok(make_edn_value(nominal, "nil", vec![])),
      Edn::Bool(b) => Ok(make_edn_value(nominal, "bool", vec![Calcit::Bool(*b)])),
      Edn::Number(n) => {
        if !n.is_finite() {
          return Err(EdnDecodeError::at(path, format!("EdnValue number must be finite, got {n}")));
        }
        Ok(make_edn_value(nominal, "number", vec![Calcit::Number(*n)]))
      }
      Edn::Str(s) => Ok(make_edn_value(nominal, "string", vec![Calcit::Str(s.clone())])),
      Edn::Tag(t) => Ok(make_edn_value(nominal, "tag", vec![Calcit::Str(t.arc_str())])),
      Edn::Symbol(s) => Ok(make_edn_value(nominal, "symbol", vec![Calcit::Str(s.clone())])),
      Edn::List(items) => {
        let mut values = Vec::with_capacity(items.0.len());
        for (idx, item) in items.0.iter().enumerate() {
          values.push(self.decode_node(node_id, item, &format!("{path}[{idx}]"), depth + 1)?);
        }
        Ok(make_edn_value(
          nominal,
          "list",
          vec![Calcit::List(Arc::new(CalcitList::Vector(values)))],
        ))
      }
      Edn::Set(items) => {
        let mut values = rpds::HashTrieSet::new_sync();
        for item in items.0.iter() {
          let item_path = format!("{path}.item");
          let decoded = self.decode_node(node_id, item, &item_path, depth + 1)?;
          if values.contains(&decoded) {
            return Err(EdnDecodeError::at(&item_path, "duplicate decoded set value"));
          }
          values.insert_mut(decoded);
        }
        Ok(make_edn_value(nominal, "set", vec![Calcit::Set(values)]))
      }
      Edn::Map(entries) => {
        let mut values = rpds::HashTrieMap::new_sync();
        for (raw_key, raw_value) in entries.0.iter() {
          let key_path = format!("{path}.key");
          let decoded_key = self.decode_node(node_id, raw_key, &key_path, depth + 1)?;
          if values.contains_key(&decoded_key) {
            return Err(EdnDecodeError::at(&key_path, "duplicate decoded map key"));
          }
          let decoded_value = self.decode_node(node_id, raw_value, &format!("{path}.value"), depth + 1)?;
          values.insert_mut(decoded_key, decoded_value);
        }
        Ok(make_edn_value(nominal, "map", vec![Calcit::Map(values)]))
      }
      Edn::Struct(s) => Err(EdnDecodeError::at(
        path,
        format!("cannot decode struct :{} into calcit.core/EdnValue", s.name),
      )),
      _ => Err(EdnDecodeError::at(
        path,
        format!("cannot decode {} into calcit.core/EdnValue", edn_kind(input)),
      )),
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
