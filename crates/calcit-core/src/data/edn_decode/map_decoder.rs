use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::builtins::quick_build_atom;
use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::{Calcit, CalcitEnumDef, CalcitEnumValue, CalcitList, CalcitStructDef, CalcitStructValue};

use super::wire::{unwrap_wire_deep, unwrap_wire_shallow};
use super::{EdnDecodeError, MAX_DECODE_DEPTH, is_core_edn_value_enum, make_edn_value, tuple_length_error};

type MapFailCache = HashMap<(usize, u8, usize), (Calcit, String, String)>;

pub(super) struct MapDecoder<'a> {
  pub(super) shape: &'a DataShapeGraph,
  /// Operation-local memo of `(node_id, kind_tag, heap_ptr) -> (pinned_input, rel_suffix, message)`.
  /// Keeping `pinned_input` alive ensures the cached `Arc` / collection allocation cannot be
  /// freed or have its address reused before `MapDecoder` finishes.
  failed: RefCell<MapFailCache>,
}

fn calcit_composite_identity(value: &Calcit) -> Option<(u8, usize)> {
  match value {
    Calcit::List(items) if !items.is_empty() => Some((1, Arc::as_ptr(items) as usize)),
    Calcit::Enum(ev) if !ev.extra.is_empty() => Some((2, ev.extra.as_ptr() as usize)),
    Calcit::Struct(sv) if !sv.values.is_empty() => Some((3, sv.values.as_ptr() as usize)),
    Calcit::Ref(_, cell) => Some((4, Arc::as_ptr(cell) as usize)),
    Calcit::Map(m) if !m.is_empty() => Some((5, std::ptr::from_ref(value) as usize)),
    Calcit::Set(s) if !s.is_empty() => Some((6, std::ptr::from_ref(value) as usize)),
    _ => None,
  }
}

impl<'a> MapDecoder<'a> {
  pub(super) fn new(shape: &'a DataShapeGraph) -> Self {
    Self {
      shape,
      failed: RefCell::new(HashMap::new()),
    }
  }

  pub(super) fn decode_node(&self, node_id: usize, input: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
    if depth > MAX_DECODE_DEPTH {
      return Err(EdnDecodeError::depth_limit(path));
    }
    let cache_key = calcit_composite_identity(input).map(|(kind, ptr)| (node_id, kind, ptr));
    if let Some(key) = cache_key
      && let Some((_, rel_suffix, message)) = self.failed.borrow().get(&key)
    {
      return Err(EdnDecodeError::at(&format!("{path}{rel_suffix}"), message.clone()));
    }
    let result = self.decode_node_uncached(node_id, input, path, depth);
    if let (Some(key), Err(err)) = (cache_key, &result)
      && !err.depth_exceeded
    {
      let rel_suffix = err.path.strip_prefix(path).unwrap_or("").to_owned();
      self
        .failed
        .borrow_mut()
        .insert(key, (input.clone(), rel_suffix, err.message.clone()));
    }
    result
  }

  fn decode_node_uncached(&self, node_id: usize, input: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
    let node = self
      .shape
      .nodes
      .get(node_id)
      .ok_or_else(|| EdnDecodeError::at(path, format!("invalid data shape node #{node_id}")))?;
    // Exact nominal targets and union/Option dispatch inspect the original
    // value first; all other shapes decode one wire layer at a time.
    let exact_enum = matches!(node, DataShapeNode::Enum { .. }) && node.accepts_runtime_kind(input);
    let converted = if exact_enum || matches!(node, DataShapeNode::Union { .. } | DataShapeNode::MapOption { .. }) {
      None
    } else if matches!(node, DataShapeNode::Dynamic) && unwrap_wire_shallow(input, path)?.is_some() {
      Some(unwrap_wire_deep(input, path, depth)?)
    } else {
      unwrap_wire_shallow(input, path)?
    };
    let wire_input = converted.is_some();
    let effective_input = if matches!(node, DataShapeNode::Struct { .. })
      && let Calcit::Enum(wire) = input
      && wire_input
      && let Some(Calcit::Map(_)) = wire.extra.first()
    {
      // Borrow the original `Calcit::Map` straight out of `wire.extra[0]` so child
      // `&Calcit` references remain stable borrows into `input`.
      &wire.extra[0]
    } else {
      converted.as_ref().unwrap_or(input)
    };
    let input = effective_input;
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
      DataShapeNode::MapOption { nominal, inner, .. } => self.decode_option(nominal, *inner, input, path, depth),
      DataShapeNode::List(inner) => self.decode_list(*inner, input, path, depth),
      DataShapeNode::Tuple(slots) => self.decode_tuple(slots, input, path, depth),
      DataShapeNode::Set(inner) => self.decode_set(*inner, input, path, depth),
      DataShapeNode::Map { key, value } => self.decode_map_entries(*key, *value, input, path, depth),
      DataShapeNode::Struct { nominal, fields, .. } => self.decode_struct(nominal, fields, input, wire_input, path, depth),
      DataShapeNode::Enum {
        nominal,
        nominal_path,
        variants,
        ..
      } => self.decode_enum(node_id, nominal, nominal_path, variants, input, wire_input, path, depth),
      DataShapeNode::Union { name, members, .. } => self.decode_union(name, members, input, path, depth),
      DataShapeNode::Ref(inner) => {
        let Calcit::Ref(_, cell) = input else {
          return Err(map_kind_mismatch(path, "ref", input));
        };
        let inner_value = cell
          .lock()
          .map_err(|_| EdnDecodeError::at(path, "cannot read poisoned ref"))?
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

  fn decode_option(
    &self,
    nominal: &Arc<CalcitEnumDef>,
    inner: usize,
    input: &Calcit,
    path: &str,
    depth: usize,
  ) -> Result<Calcit, EdnDecodeError> {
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
          let decoded = self.decode_node(inner, item, path, depth + 1)?;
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
      return match self.decode_node(inner, input, path, depth + 1) {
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
    let payload = self.decode_node(inner, input, path, depth + 1)?;
    Ok(Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::Tag(EdnTag::new("some"))),
      extra: vec![payload].into(),
      sum_type: Some(nominal.clone()),
    }))
  }

  fn decode_list(&self, inner: usize, input: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
    let Calcit::List(items) = input else {
      return Err(map_kind_mismatch(path, "list", input));
    };
    let mut values = Vec::with_capacity(items.len());
    let mut unchanged = true;
    for (idx, item) in items.iter().enumerate() {
      let decoded = self.decode_node(inner, item, &format!("{path}[{idx}]"), depth + 1)?;
      unchanged &= decoded_value_unchanged(item, &decoded);
      values.push(decoded);
    }
    if unchanged {
      Ok(input.to_owned())
    } else {
      Ok(Calcit::List(Arc::new(CalcitList::Vector(values))))
    }
  }

  fn decode_tuple(&self, slots: &[usize], input: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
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

  fn decode_set(&self, inner: usize, input: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
    let Calcit::Set(items) = input else {
      return Err(map_kind_mismatch(path, "set", input));
    };
    let mut values = rpds::HashTrieSet::new_sync();
    let mut unchanged = true;
    for item in items {
      let decoded = self.decode_node(inner, item, &format!("{path}.item"), depth + 1)?;
      if values.contains(&decoded) {
        return Err(EdnDecodeError::at(path, "duplicate decoded set value"));
      }
      unchanged &= decoded_value_unchanged(item, &decoded);
      values.insert_mut(decoded);
    }
    if unchanged { Ok(input.to_owned()) } else { Ok(Calcit::Set(values)) }
  }

  fn decode_map_entries(&self, key: usize, value: usize, input: &Calcit, path: &str, depth: usize) -> Result<Calcit, EdnDecodeError> {
    let Calcit::Map(items) = input else {
      return Err(map_kind_mismatch(path, "map", input));
    };
    let mut values = rpds::HashTrieMap::new_sync();
    let mut unchanged = true;
    for (raw_key, raw_value) in items {
      let decoded_key = self.decode_node(key, raw_key, &format!("{path}.key"), depth + 1)?;
      let decoded_value = self.decode_node(value, raw_value, &format!("{path}.value"), depth + 1)?;
      if values.contains_key(&decoded_key) {
        return Err(EdnDecodeError::at(path, "duplicate decoded map key"));
      }
      unchanged &= decoded_value_unchanged(raw_key, &decoded_key) && decoded_value_unchanged(raw_value, &decoded_value);
      values.insert_mut(decoded_key, decoded_value);
    }
    if unchanged { Ok(input.to_owned()) } else { Ok(Calcit::Map(values)) }
  }

  fn decode_struct(
    &self,
    nominal: &Arc<CalcitStructDef>,
    fields: &[(EdnTag, usize)],
    input: &Calcit,
    wire_input: bool,
    path: &str,
    depth: usize,
  ) -> Result<Calcit, EdnDecodeError> {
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
    // Closed wire maps (`EdnValue :map` / `JsonValue :object`) project known fields
    // forward-compatibly, while ordinary runtime maps enforce strict field checking
    // across both Native and JS.
    let mut wire_lookup: Option<rpds::HashTrieMapSync<Calcit, &Calcit>> = None;
    if wire_input {
      let mut normalized = rpds::HashTrieMap::new_sync();
      for (key, value) in items {
        let unwrapped_key = unwrap_wire_shallow(key, path)?.unwrap_or_else(|| key.clone());
        if normalized.contains_key(&unwrapped_key) {
          return Err(EdnDecodeError::at(path, "duplicate decoded map key"));
        }
        normalized.insert_mut(unwrapped_key, value);
      }
      wire_lookup = Some(normalized);
    } else {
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
    for (idx, (field, child)) in fields.iter().enumerate() {
      let tag_key = Calcit::Tag(field.clone());
      let str_key = Calcit::Str(Arc::from(field.ref_str()));
      let raw = if let Some(lookup) = wire_lookup.as_ref() {
        lookup.get(&tag_key).copied().or_else(|| lookup.get(&str_key).copied())
      } else {
        items.get(&tag_key).or_else(|| items.get(&str_key))
      };
      match (raw, self.shape.nodes.get(*child)) {
        (Some(value), _) => values.push(self.decode_node(*child, value, &format!("{path}.{}", field.ref_str()), depth + 1)?),
        (None, Some(DataShapeNode::MapOption { nominal, .. })) => values.push(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::Tag(EdnTag::new("none"))),
          extra: vec![].into(),
          sum_type: Some(nominal.clone()),
        })),
        (None, _) => {
          if let Some(default_val) = nominal.field_default(idx) {
            values.push(default_val.clone());
          } else {
            return Err(EdnDecodeError::at(
              path,
              format!("struct :{} is missing required field :{}", nominal.name, field.ref_str()),
            ));
          }
        }
      }
    }
    Ok(Calcit::Struct(CalcitStructValue::from_values(nominal.clone(), values)))
  }

  #[allow(clippy::too_many_arguments)]
  fn decode_enum(
    &self,
    node_id: usize,
    nominal: &Arc<CalcitEnumDef>,
    nominal_path: &Option<(Arc<str>, Arc<str>)>,
    variants: &[(EdnTag, Vec<usize>)],
    input: &Calcit,
    wire_input: bool,
    path: &str,
    depth: usize,
  ) -> Result<Calcit, EdnDecodeError> {
    let is_edn_value = is_core_edn_value_enum(nominal, nominal_path);
    if is_edn_value && !matches!(input, Calcit::Enum(_)) {
      return self.decode_plain_calcit_to_edn_value(node_id, nominal, input, path, depth);
    }
    if wire_input && !is_edn_value && !matches!(input, Calcit::Enum(_)) {
      let decode_wire_variant = |actual_tag: &str, raw_payloads: &[&Calcit]| -> Result<Calcit, EdnDecodeError> {
        let Some((variant_tag, payload_nodes)) = variants.iter().find(|(candidate, _)| candidate.ref_str() == actual_tag) else {
          return Err(EdnDecodeError::at(
            path,
            format!("enum :{} has no variant :{actual_tag}", nominal.name()),
          ));
        };
        if raw_payloads.len() != payload_nodes.len() {
          return Err(EdnDecodeError::at(
            path,
            format!(
              "enum :{} variant :{variant_tag} expects {} payload(s), got {}",
              nominal.name(),
              payload_nodes.len(),
              raw_payloads.len()
            ),
          ));
        };
        let mut values = Vec::with_capacity(payload_nodes.len());
        for (idx, (payload_node, item)) in payload_nodes.iter().zip(raw_payloads.iter()).enumerate() {
          values.push(self.decode_node(*payload_node, item, &format!("{path}.payload[{idx}]"), depth + 1)?);
        }
        Ok(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(Calcit::Tag(variant_tag.clone())),
          extra: values.into(),
          sum_type: Some(nominal.clone()),
        }))
      };
      match input {
        Calcit::Tag(tag) => return decode_wire_variant(tag.ref_str(), &[]),
        Calcit::Str(s) => return decode_wire_variant(s, &[]),
        Calcit::List(items) if !items.is_empty() => {
          let head_raw = items.first().expect("non-empty list");
          let head_val = unwrap_wire_shallow(head_raw, path)?.unwrap_or_else(|| head_raw.clone());
          let tag_name = match &head_val {
            Calcit::Tag(t) => t.ref_str().to_owned(),
            Calcit::Str(s) => s.to_string(),
            _ => {
              return Err(EdnDecodeError::at(
                path,
                format!("enum :{} list must start with a variant tag or string", nominal.name()),
              ));
            }
          };
          let rest: Vec<&Calcit> = items.iter().skip(1).collect();
          return decode_wire_variant(&tag_name, &rest);
        }
        _ => {}
      }
    }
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
    if is_edn_value
      && tag.ref_str() == "number"
      && let Some(Calcit::Number(n)) = values.first()
      && !n.is_finite()
    {
      return Err(EdnDecodeError::at(path, format!("EdnValue number must be finite, got {n}")));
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

  fn decode_union(
    &self,
    name: &Arc<str>,
    members: &[usize],
    input: &Calcit,
    path: &str,
    depth: usize,
  ) -> Result<Calcit, EdnDecodeError> {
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
      if wire.is_some() && matches!(probe, Calcit::Tag(_) | Calcit::Str(_) | Calcit::List(_)) {
        for &member in members {
          if !candidates.contains(&member)
            && matches!(
              self.shape.nodes.get(member),
              Some(DataShapeNode::Enum {
                nominal,
                nominal_path,
                ..
              }) if !is_core_edn_value_enum(nominal, nominal_path)
            )
          {
            candidates.push(member);
          }
        }
      }
      if wire.is_some() && !matches!(probe, Calcit::Nil) {
        for &member in members {
          if !candidates.contains(&member) && matches!(self.shape.nodes.get(member), Some(DataShapeNode::MapOption { .. })) {
            candidates.push(member);
          }
        }
      }
      candidates
    };
    let mut first_error = None;
    for member in candidates {
      match self.decode_node(member, input, path, depth + 1) {
        Ok(value) => return Ok(value),
        Err(error) if error.depth_exceeded => return Err(error),
        Err(error) => {
          first_error.get_or_insert(error);
        }
      }
    }
    Err(first_error.unwrap_or_else(|| map_kind_mismatch(path, &self.shape.describe_union(name, members), input)))
  }

  fn decode_plain_calcit_to_edn_value(
    &self,
    node_id: usize,
    nominal: &Arc<CalcitEnumDef>,
    input: &Calcit,
    path: &str,
    depth: usize,
  ) -> Result<Calcit, EdnDecodeError> {
    match input {
      Calcit::Nil => Ok(make_edn_value(nominal, "nil", vec![])),
      Calcit::Bool(b) => Ok(make_edn_value(nominal, "bool", vec![Calcit::Bool(*b)])),
      Calcit::Number(n) => {
        if !n.is_finite() {
          return Err(EdnDecodeError::at(path, format!("EdnValue number must be finite, got {n}")));
        }
        Ok(make_edn_value(nominal, "number", vec![Calcit::Number(*n)]))
      }
      Calcit::Str(s) => Ok(make_edn_value(nominal, "string", vec![Calcit::Str(s.clone())])),
      Calcit::Tag(t) => Ok(make_edn_value(nominal, "tag", vec![Calcit::Str(t.arc_str())])),
      Calcit::Symbol { sym, .. } => Ok(make_edn_value(nominal, "symbol", vec![Calcit::Str(sym.clone())])),
      Calcit::List(items) => {
        let mut values = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
          values.push(self.decode_node(node_id, item, &format!("{path}[{idx}]"), depth + 1)?);
        }
        Ok(make_edn_value(
          nominal,
          "list",
          vec![Calcit::List(Arc::new(CalcitList::Vector(values)))],
        ))
      }
      Calcit::Set(items) => {
        let mut values = rpds::HashTrieSet::new_sync();
        for item in items {
          let item_path = format!("{path}.item");
          let decoded = self.decode_node(node_id, item, &item_path, depth + 1)?;
          if values.contains(&decoded) {
            return Err(EdnDecodeError::at(&item_path, "duplicate decoded set value"));
          }
          values.insert_mut(decoded);
        }
        Ok(make_edn_value(nominal, "set", vec![Calcit::Set(values)]))
      }
      Calcit::Map(items) => {
        let mut values = rpds::HashTrieMap::new_sync();
        for (raw_key, raw_value) in items {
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
      Calcit::Struct(s) => Err(EdnDecodeError::at(
        path,
        format!("cannot decode struct :{} into calcit.core/EdnValue", s.struct_ref.name),
      )),
      _ => Err(EdnDecodeError::at(
        path,
        format!(
          "cannot decode {} into calcit.core/EdnValue",
          crate::calcit::brief_type_of_value(input)
        ),
      )),
    }
  }
}

fn decoded_value_unchanged(raw: &Calcit, decoded: &Calcit) -> bool {
  match (raw, decoded) {
    (Calcit::Number(a), Calcit::Number(b)) => a.to_bits() == b.to_bits(),
    _ => crate::builtins::is_identical(raw, decoded),
  }
}

fn map_kind_mismatch(path: &str, expected: &str, actual: &Calcit) -> EdnDecodeError {
  EdnDecodeError::at(
    path,
    format!("expected {expected}, got {}", crate::calcit::brief_type_of_value(actual)),
  )
}
