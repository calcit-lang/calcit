use std::sync::Arc;

use super::{DataShapeError, DataShapeGraph, DataShapeNode, DataShapeValueError, MAX_SHAPE_VALUE_DEPTH, tuple_length_mismatch};
use crate::calcit::Calcit;
use crate::calcit::type_annotation::is_native_ffi_resource_value;

impl DataShapeGraph {
  pub(super) fn validate_edn_decode_representable(&self) -> Result<(), DataShapeError> {
    for node in &self.nodes {
      match node {
        DataShapeNode::Dynamic => {
          return Err(DataShapeError::new("Dynamic is not supported by typed Cirru EDN codecs"));
        }
        DataShapeNode::FfiResource => {
          return Err(DataShapeError::new("FfiResource cannot be represented in Cirru EDN"));
        }
        DataShapeNode::Ref(_) => {
          return Err(DataShapeError::new(
            "Ref (atom) is mutable runtime state and is not supported by typed Cirru EDN codecs",
          ));
        }
        _ => {}
      }
    }
    Ok(())
  }

  pub(super) fn validate_edn_encode_representable(&self) -> Result<(), DataShapeError> {
    self.validate_edn_decode_representable()?;
    for node in &self.nodes {
      match node {
        DataShapeNode::Unit => {
          return Err(DataShapeError::new("Unit (&unit) cannot be represented in Cirru EDN"));
        }
        DataShapeNode::MapOption { inner, .. } => {
          if matches!(self.nodes.get(*inner), Some(DataShapeNode::Nil)) {
            return Err(DataShapeError::new(
              "Option<Nil> is not supported by format-cirru-edn-as because nil is ambiguous between :none and :some nil",
            ));
          }
        }
        DataShapeNode::Union { name, members, .. } => {
          self.validate_edn_encode_union(name.as_ref(), members)?;
        }
        _ => {}
      }
    }
    Ok(())
  }

  fn validate_edn_encode_union(&self, union_name: &str, members: &[usize]) -> Result<(), DataShapeError> {
    let unwrap_ref = |mut idx: usize| -> Option<&DataShapeNode> {
      for _ in 0..16 {
        match self.nodes.get(idx)? {
          DataShapeNode::Ref(inner) => idx = *inner,
          other => return Some(other),
        }
      }
      None
    };

    let mut has_tag = false;
    let mut has_nil = false;
    let mut has_tag_or_str_map = false;
    let mut structs: Vec<(&str, std::collections::HashSet<&str>, std::collections::HashSet<&str>)> = Vec::new();
    let mut seen_enum_variants: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    let mut zero_arity_enum: Option<&str> = None;

    for &m_idx in members {
      let Some(m_node) = unwrap_ref(m_idx) else {
        continue;
      };
      match m_node {
        DataShapeNode::Nil => has_nil = true,
        DataShapeNode::Tag => has_tag = true,
        DataShapeNode::Map { key, .. } => {
          if matches!(unwrap_ref(*key), Some(DataShapeNode::Tag | DataShapeNode::String)) {
            has_tag_or_str_map = true;
          }
        }
        DataShapeNode::Struct { nominal, fields, .. } => {
          let all: std::collections::HashSet<&str> = fields.iter().map(|(f, _)| f.ref_str()).collect();
          let req: std::collections::HashSet<&str> = fields
            .iter()
            .enumerate()
            .filter_map(|(i, (f, fnode))| {
              let is_opt = matches!(unwrap_ref(*fnode), Some(DataShapeNode::MapOption { .. }));
              (!is_opt && nominal.field_default(i).is_none()).then_some(f.ref_str())
            })
            .collect();
          structs.push((nominal.name.ref_str(), req, all));
        }
        DataShapeNode::Enum {
          nominal,
          nominal_path,
          variants,
          ..
        } => {
          let is_ev = nominal_path
            .as_ref()
            .is_some_and(|(ns, def)| ns.as_ref() == "calcit.core" && def.as_ref() == "EdnValue")
            || nominal.definition_ref().map(AsRef::as_ref) == Some("calcit.core/EdnValue");
          if is_ev && members.len() > 1 {
            return Err(DataShapeError::new(format!(
              "Union :{union_name} cannot unambiguously combine EdnValue with other arms in format-cirru-edn-as"
            )));
          }
          for (v_tag, payloads) in variants {
            if payloads.is_empty() {
              zero_arity_enum.get_or_insert_with(|| nominal.name().ref_str());
            }
            if let Some(prev_enum) = seen_enum_variants.insert(v_tag.ref_str(), nominal.name().ref_str()) {
              return Err(DataShapeError::new(format!(
                "Union :{union_name} has enums :{prev_enum} and :{} sharing variant :{} in format-cirru-edn-as",
                nominal.name(),
                v_tag
              )));
            }
          }
        }
        DataShapeNode::MapOption { inner, .. } => {
          if has_nil {
            return Err(DataShapeError::new(format!(
              "Union :{union_name} cannot unambiguously combine Option and Nil in format-cirru-edn-as"
            )));
          }
          has_nil = true;
          let inner_node = unwrap_ref(*inner);
          for &other_idx in members {
            if other_idx == m_idx {
              continue;
            }
            if let (Some(in_n), Some(ot_n)) = (inner_node, unwrap_ref(other_idx))
              && std::mem::discriminant(in_n) == std::mem::discriminant(ot_n)
            {
              return Err(DataShapeError::new(format!(
                "Union :{union_name} cannot unambiguously combine Option<{}> with {} in format-cirru-edn-as",
                in_n.expected_kind(),
                ot_n.expected_kind()
              )));
            }
          }
        }
        _ => {}
      }
    }

    if has_tag && let Some(ename) = zero_arity_enum {
      return Err(DataShapeError::new(format!(
        "Union :{union_name} cannot unambiguously combine Tag and zero-payload variants of enum :{ename} in format-cirru-edn-as"
      )));
    }
    if has_tag_or_str_map && let Some((sname, _, _)) = structs.first() {
      return Err(DataShapeError::new(format!(
        "Union :{union_name} cannot unambiguously combine Map and Struct :{sname} in format-cirru-edn-as"
      )));
    }
    for i in 0..structs.len() {
      for j in (i + 1)..structs.len() {
        let (name_a, req_a, all_a) = &structs[i];
        let (name_b, req_b, all_b) = &structs[j];
        if req_a.is_subset(all_b) && req_b.is_subset(all_a) {
          return Err(DataShapeError::new(format!(
            "Union :{union_name} has overlapping structs :{name_a} and :{name_b} that share one map shape in format-cirru-edn-as"
          )));
        }
      }
    }
    Ok(())
  }

  pub(super) fn validate_json_representable(&self) -> Result<(), DataShapeError> {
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
      DataShapeNode::FfiResource if is_native_ffi_resource_value(value) => Ok(()),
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
      (Self::FfiResource, value) if is_native_ffi_resource_value(value) => true,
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
}

fn shape_kind_mismatch(path: &str, expected: &str, actual: &Calcit) -> DataShapeValueError {
  DataShapeValueError::at(
    path,
    format!("expected {expected}, got {}", crate::calcit::brief_type_of_value(actual)),
  )
}
