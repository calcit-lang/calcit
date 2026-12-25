use std::sync::Arc;

use super::{DataShapeError, DataShapeGraph, DataShapeNode, DataShapeValueError, MAX_SHAPE_VALUE_DEPTH, tuple_length_mismatch};
use crate::calcit::Calcit;
use crate::calcit::type_annotation::is_native_ffi_resource_value;

impl DataShapeGraph {
  /// Depth-first traversal from `self.root` carrying the human-readable field/variant path.
  fn visit_nodes_with_path(
    &self,
    check: &mut impl FnMut(&DataShapeNode, &str) -> Result<(), DataShapeError>,
  ) -> Result<(), DataShapeError> {
    fn walk(
      graph: &DataShapeGraph,
      idx: usize,
      path: &mut Vec<String>,
      visited: &mut std::collections::HashSet<usize>,
      check: &mut impl FnMut(&DataShapeNode, &str) -> Result<(), DataShapeError>,
    ) -> Result<(), DataShapeError> {
      if !visited.insert(idx) {
        return Ok(());
      }
      let Some(node) = graph.nodes.get(idx) else {
        return Ok(());
      };
      let joined = path.join(" -> ");
      check(node, &joined)?;
      match node {
        DataShapeNode::List(inner) => {
          path.push("List<item>".to_owned());
          walk(graph, *inner, path, visited, check)?;
          path.pop();
        }
        DataShapeNode::Set(inner) => {
          path.push("Set<item>".to_owned());
          walk(graph, *inner, path, visited, check)?;
          path.pop();
        }
        DataShapeNode::MapOption { inner, .. } => {
          path.push("Option<some>".to_owned());
          walk(graph, *inner, path, visited, check)?;
          path.pop();
        }
        DataShapeNode::Ref(inner) => {
          path.push("Ref<inner>".to_owned());
          walk(graph, *inner, path, visited, check)?;
          path.pop();
        }
        DataShapeNode::Tuple(items) => {
          for (i, item) in items.iter().enumerate() {
            path.push(format!("Tuple[{i}]"));
            walk(graph, *item, path, visited, check)?;
            path.pop();
          }
        }
        DataShapeNode::Map { key, value } => {
          path.push("Map<key>".to_owned());
          walk(graph, *key, path, visited, check)?;
          path.pop();
          path.push("Map<value>".to_owned());
          walk(graph, *value, path, visited, check)?;
          path.pop();
        }
        DataShapeNode::Struct { nominal, fields, .. } => {
          for (field, field_idx) in fields {
            path.push(format!("{}.:{field}", nominal.name));
            walk(graph, *field_idx, path, visited, check)?;
            path.pop();
          }
        }
        DataShapeNode::Enum { nominal, variants, .. } => {
          for (tag, payloads) in variants {
            let payload_count = payloads.len();
            for (i, payload_idx) in payloads.iter().enumerate() {
              let seg = if payload_count > 1 {
                format!("{}:::{tag}[{i}]", nominal.name())
              } else {
                format!("{}:::{tag}", nominal.name())
              };
              path.push(seg);
              walk(graph, *payload_idx, path, visited, check)?;
              path.pop();
            }
          }
        }
        DataShapeNode::Union { name, members, .. } => {
          for (i, member_idx) in members.iter().enumerate() {
            path.push(format!("Union:{name}[{i}]"));
            walk(graph, *member_idx, path, visited, check)?;
            path.pop();
          }
        }
        _ => {}
      }
      Ok(())
    }
    walk(self, self.root, &mut Vec::new(), &mut std::collections::HashSet::new(), check)
  }

  pub(super) fn validate_edn_decode_representable(&self) -> Result<(), DataShapeError> {
    self.visit_nodes_with_path(&mut |node, path| match node {
      DataShapeNode::Dynamic => Err(
        DataShapeError::new("Dynamic is not supported by typed Cirru EDN codecs")
          .with_path(path)
          .with_hint("narrow Dynamic to a concrete type, or decode/encode via EdnValue"),
      ),
      DataShapeNode::FfiResource => Err(
        DataShapeError::new("FfiResource cannot be represented in Cirru EDN")
          .with_path(path)
          .with_hint("extract serializable fields from the FfiResource handle before serialization"),
      ),
      DataShapeNode::Ref(_) => Err(
        DataShapeError::new("Ref (atom) is mutable runtime state and is not supported by typed Cirru EDN codecs")
          .with_path(path)
          .with_hint("deref Ref<T> to a pure value T before serialization, or store pure data in the schema"),
      ),
      _ => Ok(()),
    })
  }

  pub(crate) fn node_admits_edn_nil(&self, root: usize) -> bool {
    fn visit(graph: &DataShapeGraph, idx: usize, seen: &mut std::collections::HashSet<usize>) -> bool {
      if !seen.insert(idx) {
        return false;
      }
      match graph.nodes.get(idx) {
        Some(DataShapeNode::Nil | DataShapeNode::MapOption { .. }) => true,
        Some(DataShapeNode::Ref(inner)) => visit(graph, *inner, seen),
        Some(DataShapeNode::Enum { nominal, nominal_path, .. }) => {
          nominal_path
            .as_ref()
            .is_some_and(|(ns, def)| ns.as_ref() == "calcit.core" && def.as_ref() == "EdnValue")
            || nominal.definition_ref().map(AsRef::as_ref) == Some("calcit.core/EdnValue")
        }
        Some(DataShapeNode::Union { members, .. }) => members.iter().any(|&m| visit(graph, m, seen)),
        _ => false,
      }
    }
    visit(self, root, &mut std::collections::HashSet::new())
  }

  pub(super) fn validate_edn_encode_representable(&self) -> Result<(), DataShapeError> {
    self.validate_edn_decode_representable()?;
    self.visit_nodes_with_path(&mut |node, path| match node {
      DataShapeNode::Unit => Err(
        DataShapeError::new("Unit (&unit) cannot be represented in Cirru EDN")
          .with_path(path)
          .with_hint("replace Unit (&unit) with a serializable type such as Nil, Bool, or a nominal Enum"),
      ),
      DataShapeNode::MapOption { inner, .. } => {
        if self.node_admits_edn_nil(*inner) {
          let inner_label = self.nodes.get(*inner).map(DataShapeNode::expected_kind).unwrap_or("nil");
          return Err(
            DataShapeError::new(format!(
              "Option<{inner_label}> is not supported by format-cirru-edn-as because nil is ambiguous between :none and :some"
            ))
            .with_path(path)
            .with_hint("wrap the inner type in a nominal Enum or Struct so :none and :some have distinct wire forms"),
          );
        }
        Ok(())
      }
      DataShapeNode::Union { name, members, .. } => self
        .validate_edn_encode_union(name.as_ref(), members)
        .map_err(|err| err.with_path(path)),
      _ => Ok(()),
    })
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

    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum WireKind {
      Nil,
      Bool,
      Number,
      String,
      Symbol,
      Tag,
      Buffer,
      CirruQuote,
      List,
      Set,
      Map,
    }

    // Collect every wire node an arm can emit (expanding `MapOption { inner }` into
    // `Nil` + `inner`'s emitted nodes, and nested `Union` arms with a cycle guard).
    let mut emitted_nodes: Vec<(usize, &DataShapeNode)> = Vec::new();
    let mut seen_kinds: std::collections::HashMap<WireKind, usize> = std::collections::HashMap::new();
    let mut has_tag = false;
    let mut has_any_map = false;
    let mut has_tag_or_str_map = false;
    let mut has_list = false;
    let mut has_option_tuple = false;
    let mut structs: Vec<(&str, std::collections::HashSet<&str>, std::collections::HashSet<&str>, bool)> = Vec::new();
    let mut seen_enum_variants: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    let mut zero_arity_enum: Option<&str> = None;

    const UNION_COLLISION_HINT: &str = "wrap colliding union arms in a tagged nominal Enum so each variant has a distinct wire tag";
    let mut record_kind = |arm_idx: usize, kind: WireKind, label: &str| -> Result<(), DataShapeError> {
      if let Some(prev_arm) = seen_kinds.insert(kind, arm_idx)
        && prev_arm != arm_idx
      {
        return Err(
          DataShapeError::new(format!(
            "Union :{union_name} has overlapping {label} wire representations across arms in format-cirru-edn-as"
          ))
          .with_hint(UNION_COLLISION_HINT),
        );
      }
      Ok(())
    };

    for (arm_pos, &m_idx) in members.iter().enumerate() {
      let mut stack = vec![(m_idx, false)];
      let mut visited = std::collections::HashSet::new();
      while let Some((cur_idx, via_option)) = stack.pop() {
        if !visited.insert((cur_idx, via_option)) {
          continue;
        }
        let Some(cur_node) = unwrap_ref(cur_idx) else {
          continue;
        };
        match cur_node {
          DataShapeNode::MapOption { inner, .. } => {
            record_kind(arm_pos, WireKind::Nil, "nil")?;
            stack.push((*inner, true));
          }
          DataShapeNode::Union { members: sub, .. } => {
            for &s in sub {
              stack.push((s, via_option));
            }
          }
          DataShapeNode::Tuple(_) if via_option => {
            has_option_tuple = true;
            emitted_nodes.push((arm_pos, cur_node));
          }
          other => emitted_nodes.push((arm_pos, other)),
        }
      }
    }

    let key_admits_tag_or_str = |key_idx: usize| -> bool {
      let mut stack = vec![key_idx];
      let mut visited = std::collections::HashSet::new();
      while let Some(cur) = stack.pop() {
        if !visited.insert(cur) {
          continue;
        }
        match unwrap_ref(cur) {
          Some(DataShapeNode::Tag | DataShapeNode::String) => return true,
          Some(DataShapeNode::Enum { nominal, nominal_path, .. })
            if nominal_path
              .as_ref()
              .is_some_and(|(ns, def)| ns.as_ref() == "calcit.core" && def.as_ref() == "EdnValue")
              || nominal.definition_ref().map(AsRef::as_ref) == Some("calcit.core/EdnValue") =>
          {
            return true;
          }
          Some(DataShapeNode::MapOption { inner, .. }) => stack.push(*inner),
          Some(DataShapeNode::Union { members: sub, .. }) => stack.extend(sub.iter().copied()),
          _ => {}
        }
      }
      false
    };

    for (arm_pos, m_node) in emitted_nodes {
      match m_node {
        DataShapeNode::Nil => record_kind(arm_pos, WireKind::Nil, "nil")?,
        DataShapeNode::Bool => record_kind(arm_pos, WireKind::Bool, "bool")?,
        DataShapeNode::Number | DataShapeNode::Numeric(_) => record_kind(arm_pos, WireKind::Number, "number")?,
        DataShapeNode::String => record_kind(arm_pos, WireKind::String, "string")?,
        DataShapeNode::Symbol => record_kind(arm_pos, WireKind::Symbol, "symbol")?,
        DataShapeNode::Tag => {
          has_tag = true;
          record_kind(arm_pos, WireKind::Tag, "tag")?;
        }
        DataShapeNode::Buffer => record_kind(arm_pos, WireKind::Buffer, "buffer")?,
        DataShapeNode::CirruQuote => record_kind(arm_pos, WireKind::CirruQuote, "cirru-quote")?,
        DataShapeNode::List(_) => {
          has_list = true;
          record_kind(arm_pos, WireKind::List, "list")?;
        }
        DataShapeNode::Set(_) => record_kind(arm_pos, WireKind::Set, "set")?,
        DataShapeNode::Map { key, .. } => {
          has_any_map = true;
          record_kind(arm_pos, WireKind::Map, "map")?;
          if key_admits_tag_or_str(*key) {
            has_tag_or_str_map = true;
          }
        }
        DataShapeNode::Struct { nominal, fields, .. } => {
          let all: std::collections::HashSet<&str> = fields.iter().map(|(f, _)| f.ref_str()).collect();
          let mut can_emit_empty_map = true;
          let req: std::collections::HashSet<&str> = fields
            .iter()
            .enumerate()
            .filter_map(|(i, (f, fnode))| {
              let is_opt = matches!(unwrap_ref(*fnode), Some(DataShapeNode::MapOption { .. }));
              if !is_opt {
                can_emit_empty_map = false;
              }
              (!is_opt && nominal.field_default(i).is_none()).then_some(f.ref_str())
            })
            .collect();
          structs.push((nominal.name.ref_str(), req, all, can_emit_empty_map));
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
            return Err(
              DataShapeError::new(format!(
                "Union :{union_name} cannot unambiguously combine EdnValue with other arms in format-cirru-edn-as"
              ))
              .with_hint(UNION_COLLISION_HINT),
            );
          }
          for (v_tag, payloads) in variants {
            if payloads.is_empty() {
              zero_arity_enum.get_or_insert_with(|| nominal.name().ref_str());
            }
            if let Some(prev_enum) = seen_enum_variants.insert(v_tag.ref_str(), nominal.name().ref_str()) {
              return Err(
                DataShapeError::new(format!(
                  "Union :{union_name} has enums :{prev_enum} and :{} sharing variant :{} in format-cirru-edn-as",
                  nominal.name(),
                  v_tag
                ))
                .with_hint(UNION_COLLISION_HINT),
              );
            }
          }
        }
        _ => {}
      }
    }

    if has_list && has_option_tuple {
      return Err(
        DataShapeError::new(format!(
          "Union :{union_name} cannot unambiguously combine List and Option<Tuple> in format-cirru-edn-as"
        ))
        .with_hint(UNION_COLLISION_HINT),
      );
    }
    if has_tag && let Some(ename) = zero_arity_enum {
      return Err(
        DataShapeError::new(format!(
          "Union :{union_name} cannot unambiguously combine Tag and zero-payload variants of enum :{ename} in format-cirru-edn-as"
        ))
        .with_hint(UNION_COLLISION_HINT),
      );
    }
    if has_tag_or_str_map && let Some((sname, _, _, _)) = structs.first() {
      return Err(
        DataShapeError::new(format!(
          "Union :{union_name} cannot unambiguously combine Map and Struct :{sname} in format-cirru-edn-as"
        ))
        .with_hint(UNION_COLLISION_HINT),
      );
    }
    if has_any_map && let Some((sname, _, _, _)) = structs.iter().find(|(_, _, _, can_empty)| *can_empty) {
      return Err(
        DataShapeError::new(format!(
          "Union :{union_name} cannot unambiguously combine Map and empty-map-emitting Struct :{sname} in format-cirru-edn-as"
        ))
        .with_hint(UNION_COLLISION_HINT),
      );
    }
    for i in 0..structs.len() {
      for j in (i + 1)..structs.len() {
        let (name_a, req_a, all_a, _) = &structs[i];
        let (name_b, req_b, all_b, _) = &structs[j];
        if req_a.is_subset(all_b) && req_b.is_subset(all_a) {
          return Err(
            DataShapeError::new(format!(
              "Union :{union_name} has overlapping structs :{name_a} and :{name_b} that share one map shape in format-cirru-edn-as"
            ))
            .with_hint(UNION_COLLISION_HINT),
          );
        }
      }
    }
    Ok(())
  }

  pub(super) fn validate_json_representable(&self) -> Result<(), DataShapeError> {
    self.visit_nodes_with_path(&mut |node, path| match node {
      DataShapeNode::Dynamic => Err(
        DataShapeError::new("Dynamic is not supported by typed JSON codecs")
          .with_path(path)
          .with_hint("narrow Dynamic to a concrete type before JSON serialization"),
      ),
      DataShapeNode::Unit => Err(
        DataShapeError::new("Unit (&unit) cannot be represented in JSON")
          .with_path(path)
          .with_hint("replace Unit (&unit) with a serializable type such as Nil, Bool, or a nominal Enum"),
      ),
      DataShapeNode::Symbol => Err(
        DataShapeError::new("Symbol cannot be represented in JSON")
          .with_path(path)
          .with_hint("convert Symbol to String before JSON serialization, or use Cirru EDN codecs"),
      ),
      DataShapeNode::Buffer => Err(
        DataShapeError::new("Buffer cannot be represented in JSON")
          .with_path(path)
          .with_hint("encode Buffer as a String (e.g. base64/hex) before JSON serialization, or use Cirru EDN codecs"),
      ),
      DataShapeNode::CirruQuote => Err(
        DataShapeError::new("CirruQuote cannot be represented in JSON")
          .with_path(path)
          .with_hint("convert CirruQuote to String before JSON serialization, or use Cirru EDN codecs"),
      ),
      DataShapeNode::Ref(_) => Err(
        DataShapeError::new("Ref cannot be represented in JSON")
          .with_path(path)
          .with_hint("deref Ref<T> to a pure value T before serialization, or store pure data in the schema"),
      ),
      DataShapeNode::FfiResource => Err(
        DataShapeError::new("FfiResource cannot be represented in JSON")
          .with_path(path)
          .with_hint("extract serializable fields from the FfiResource handle before serialization"),
      ),
      DataShapeNode::Map { key, .. } => {
        let key_node = self.nodes.get(*key);
        if !matches!(key_node, Some(DataShapeNode::String | DataShapeNode::Tag)) {
          let got = key_node.map(DataShapeNode::expected_kind).unwrap_or("unknown");
          return Err(
            DataShapeError::new(format!("JSON object keys must be String or Tag, got {got}"))
              .with_path(path)
              .with_hint("use String or Tag keys for JSON maps, or represent entries as List<Tuple<K, V>>"),
          );
        }
        Ok(())
      }
      DataShapeNode::MapOption { inner, .. } => {
        if matches!(self.nodes.get(*inner), Some(DataShapeNode::Nil)) {
          return Err(
            DataShapeError::new(
              "Option<Nil> is not supported by typed JSON codecs because null is ambiguous between :none and :some nil",
            )
            .with_path(path)
            .with_hint("wrap the inner type in a nominal Enum or Struct so :none and :some have distinct wire forms"),
          );
        }
        Ok(())
      }
      _ => Ok(()),
    })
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
