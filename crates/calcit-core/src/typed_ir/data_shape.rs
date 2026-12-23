//! DataShape syntax lowering, wire-type inference, and JSON graph serialization.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::{CORE_NS, Calcit, CalcitList, CalcitSyntax, CalcitTypeAnnotation, DYNAMIC_TYPE};
use crate::program;

use super::ast::{TypedExpr, TypedExprKind, TypedLiteral};
use super::audit::is_dynamic_expr_type;
use super::lower_expr::lower_expr;
use super::lower_nominal::infer_homogeneous_type;
use super::{current_lowering_ns, normalize_lexical_type_vars};

pub(super) fn lower_data_shape_syntax_expr(
  syntax: CalcitSyntax,
  items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> TypedExpr {
  let Some(raw_input) = items.get(1) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  let Some(type_form) = items.get(2) else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  let input = lower_expr(raw_input, scope, compiled);
  let desugared = crate::calcit::type_expr::desugar_quoted_form(type_form)
    .or_else(|| crate::calcit::type_expr::desugar_bare_form(type_form))
    .and_then(Result::ok);
  let target_ty = normalize_lexical_type_vars(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
    desugared.as_ref().unwrap_or(type_form),
    &[],
  ));
  let lowering_ns = current_lowering_ns();
  let default_ns = if lowering_ns.is_empty() { CORE_NS } else { lowering_ns.as_ref() };
  let shape_graph = items.get(3).and_then(DataShapeGraph::from_calcit_handle).or_else(|| match syntax {
    CalcitSyntax::ParseCirruEdnAs | CalcitSyntax::TryParseCirruEdnAs => {
      DataShapeGraph::build_for_edn_decode(target_ty.as_ref(), default_ns)
        .ok()
        .map(Arc::new)
    }
    CalcitSyntax::FormatCirruEdnAs => DataShapeGraph::build_for_edn_encode(target_ty.as_ref(), default_ns)
      .ok()
      .map(Arc::new),
    CalcitSyntax::TryParseJsonAs | CalcitSyntax::FormatJsonAs => {
      DataShapeGraph::build_for_json(target_ty.as_ref(), default_ns).ok().map(Arc::new)
    }
    CalcitSyntax::DecodeMapAs | CalcitSyntax::TryDecodeMapAs => {
      DataShapeGraph::build_open(target_ty.as_ref(), default_ns).ok().map(Arc::new)
    }
    CalcitSyntax::EncodeMapAs => DataShapeGraph::build_for_encode(target_ty.as_ref(), default_ns).ok().map(Arc::new),
    _ => None,
  });
  let Some(graph) = shape_graph else {
    return TypedExpr {
      ty: DYNAMIC_TYPE.clone(),
      kind: TypedExprKind::Opaque(Calcit::List(Arc::new(items.clone()))),
      location: None,
    };
  };
  let resolved_target_ty = resolve_target_type_from_shape_graph(&graph, &target_ty);
  let (callee_def, return_ty) = match syntax {
    CalcitSyntax::ParseCirruEdnAs => ("parse-cirru-edn-as", resolved_target_ty),
    CalcitSyntax::TryParseCirruEdnAs => (
      "try-parse-cirru-edn-as",
      CalcitTypeAnnotation::core_result_type(resolved_target_ty, Arc::new(CalcitTypeAnnotation::String)),
    ),
    CalcitSyntax::TryParseJsonAs => (
      "try-parse-json-as",
      CalcitTypeAnnotation::core_result_type(resolved_target_ty, Arc::new(CalcitTypeAnnotation::String)),
    ),
    CalcitSyntax::FormatCirruEdnAs => ("format-cirru-edn-as", Arc::new(CalcitTypeAnnotation::String)),
    CalcitSyntax::FormatJsonAs => ("format-json-as", Arc::new(CalcitTypeAnnotation::String)),
    CalcitSyntax::DecodeMapAs => ("decode-map-as", resolved_target_ty),
    CalcitSyntax::TryDecodeMapAs => (
      "try-decode-map-as",
      CalcitTypeAnnotation::core_result_type(resolved_target_ty, Arc::new(CalcitTypeAnnotation::String)),
    ),
    CalcitSyntax::EncodeMapAs => ("encode-map-as", infer_encoded_map_return_type(&graph)),
    _ => unreachable!("non-data-shape syntax"),
  };
  let shape_json = serialize_data_shape_graph_json(&graph);
  let shape_arg = TypedExpr {
    ty: Arc::new(CalcitTypeAnnotation::String),
    kind: TypedExprKind::Literal(TypedLiteral::Str(Arc::from(shape_json))),
    location: None,
  };
  TypedExpr {
    ty: return_ty,
    kind: TypedExprKind::CallDirect {
      callee_ns: Arc::from(CORE_NS),
      callee_def: Arc::from(callee_def),
      args: vec![input, shape_arg],
    },
    location: None,
  }
}

fn resolve_target_type_from_shape_graph(graph: &DataShapeGraph, fallback: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match graph.nodes.get(graph.root) {
    Some(DataShapeNode::Struct { nominal, type_args, .. }) => {
      if type_args.is_empty() {
        Arc::new(CalcitTypeAnnotation::struct_type(nominal.clone()))
      } else {
        Arc::new(CalcitTypeAnnotation::Struct(nominal.clone(), Arc::new(type_args.to_vec())))
      }
    }
    Some(DataShapeNode::Enum { nominal, type_args, .. }) => {
      if type_args.is_empty() {
        Arc::new(CalcitTypeAnnotation::enum_type(nominal.clone()))
      } else {
        Arc::new(CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(type_args.to_vec())))
      }
    }
    _ => fallback.clone(),
  }
}

pub(crate) fn infer_encoded_map_return_type(graph: &DataShapeGraph) -> Arc<CalcitTypeAnnotation> {
  let graph_is_closed = !graph.nodes.iter().any(|n| matches!(n, DataShapeNode::Dynamic));
  let mut active_stack = Vec::new();
  let mut memo = HashMap::new();
  let mut root_cycle = None;
  infer_encoded_node_type(graph, graph.root, graph_is_closed, &mut active_stack, &mut memo, &mut root_cycle).unwrap_or_else(|| {
    if graph_is_closed {
      encoded_wire_value_type()
    } else {
      DYNAMIC_TYPE.clone()
    }
  })
}

fn encoded_wire_value_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::EncodedData))
}

fn merge_cycle_pos(dst: &mut Option<usize>, src: Option<usize>) {
  if let Some(p) = src {
    *dst = Some(dst.map_or(p, |cur| cur.min(p)));
  }
}

fn infer_encoded_node_type(
  graph: &DataShapeGraph,
  node_id: usize,
  graph_is_closed: bool,
  active_stack: &mut Vec<usize>,
  memo: &mut HashMap<usize, Option<Arc<CalcitTypeAnnotation>>>,
  out_cycle_pos: &mut Option<usize>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(cached) = memo.get(&node_id) {
    return cached.clone();
  }
  if let Some(pos) = active_stack.iter().position(|&id| id == node_id) {
    merge_cycle_pos(out_cycle_pos, Some(pos));
    return graph_is_closed.then(encoded_wire_value_type);
  }
  let my_pos = active_stack.len();
  active_stack.push(node_id);
  let mut child_cycle: Option<usize> = None;
  let res = match graph.nodes.get(node_id) {
    None | Some(DataShapeNode::Dynamic) => None,
    Some(DataShapeNode::Nil) => Some(Arc::new(CalcitTypeAnnotation::Nil)),
    Some(DataShapeNode::Unit) => Some(Arc::new(CalcitTypeAnnotation::Unit)),
    Some(DataShapeNode::Bool) => Some(Arc::new(CalcitTypeAnnotation::Bool)),
    Some(DataShapeNode::Number | DataShapeNode::Numeric(_)) => Some(Arc::new(CalcitTypeAnnotation::Number)),
    Some(DataShapeNode::String) => Some(Arc::new(CalcitTypeAnnotation::String)),
    Some(DataShapeNode::Symbol) => Some(Arc::new(CalcitTypeAnnotation::Symbol)),
    Some(DataShapeNode::Tag) => Some(Arc::new(CalcitTypeAnnotation::Tag)),
    Some(DataShapeNode::Buffer) => Some(Arc::new(CalcitTypeAnnotation::Buffer)),
    Some(DataShapeNode::CirruQuote) => Some(Arc::new(CalcitTypeAnnotation::CirruQuote)),
    Some(DataShapeNode::Ref(inner)) => infer_encoded_node_type(graph, *inner, graph_is_closed, active_stack, memo, &mut child_cycle)
      .map(|t| Arc::new(CalcitTypeAnnotation::Ref(t, Default::default()))),
    Some(DataShapeNode::MapOption { .. }) => graph_is_closed.then(encoded_wire_value_type),
    Some(DataShapeNode::List(inner)) => infer_encoded_node_type(graph, *inner, graph_is_closed, active_stack, memo, &mut child_cycle)
      .map(|t| Arc::new(CalcitTypeAnnotation::List(t))),
    Some(DataShapeNode::Set(inner)) => infer_encoded_node_type(graph, *inner, graph_is_closed, active_stack, memo, &mut child_cycle)
      .map(|t| Arc::new(CalcitTypeAnnotation::Set(t))),
    Some(DataShapeNode::Map { key, value }) => {
      if let (Some(k_ty), Some(v_ty)) = (
        infer_encoded_node_type(graph, *key, graph_is_closed, active_stack, memo, &mut child_cycle),
        infer_encoded_node_type(graph, *value, graph_is_closed, active_stack, memo, &mut child_cycle),
      ) {
        Some(Arc::new(CalcitTypeAnnotation::Map(k_ty, v_ty)))
      } else {
        None
      }
    }
    Some(DataShapeNode::Tuple(slots)) => {
      let mut slot_tys = Vec::with_capacity(slots.len());
      let mut ok = true;
      for slot in slots {
        if let Some(st) = infer_encoded_node_type(graph, *slot, graph_is_closed, active_stack, memo, &mut child_cycle) {
          slot_tys.push(st);
        } else {
          ok = false;
          break;
        }
      }
      ok.then(|| Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slot_tys))))
    }
    Some(DataShapeNode::Struct { fields, .. }) => {
      let mut field_tys = Vec::with_capacity(fields.len());
      let mut ok = true;
      for (_, idx) in fields {
        let actual_idx = match graph.nodes.get(*idx) {
          Some(DataShapeNode::MapOption { inner, .. }) => *inner,
          _ => *idx,
        };
        if let Some(ft) = infer_encoded_node_type(graph, actual_idx, graph_is_closed, active_stack, memo, &mut child_cycle) {
          field_tys.push(ft);
        } else {
          ok = false;
          break;
        }
      }
      if !ok {
        None
      } else {
        let mut val_ty = infer_homogeneous_type(field_tys.iter());
        if is_dynamic_expr_type(&val_ty) {
          if graph_is_closed {
            val_ty = encoded_wire_value_type();
            Some(Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty)))
          } else {
            None
          }
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), val_ty)))
        }
      }
    }
    Some(DataShapeNode::Enum {
      nominal,
      type_args,
      variants,
      ..
    }) => {
      fn shape_node_transforms_value(
        graph: &crate::calcit::data_shape::DataShapeGraph,
        node_id: usize,
        seen: &mut HashSet<usize>,
      ) -> bool {
        if !seen.insert(node_id) {
          return false;
        }
        match graph.nodes.get(node_id) {
          Some(
            crate::calcit::data_shape::DataShapeNode::Struct { .. }
            | crate::calcit::data_shape::DataShapeNode::MapOption { .. }
            | crate::calcit::data_shape::DataShapeNode::Union { .. }
            | crate::calcit::data_shape::DataShapeNode::Dynamic,
          ) => true,
          Some(
            crate::calcit::data_shape::DataShapeNode::List(inner)
            | crate::calcit::data_shape::DataShapeNode::Set(inner)
            | crate::calcit::data_shape::DataShapeNode::Ref(inner),
          ) => shape_node_transforms_value(graph, *inner, seen),
          Some(crate::calcit::data_shape::DataShapeNode::Tuple(slots)) => {
            slots.iter().any(|s| shape_node_transforms_value(graph, *s, seen))
          }
          Some(crate::calcit::data_shape::DataShapeNode::Map { key, value }) => {
            shape_node_transforms_value(graph, *key, seen) || shape_node_transforms_value(graph, *value, seen)
          }
          Some(crate::calcit::data_shape::DataShapeNode::Enum { variants, .. }) => variants
            .iter()
            .any(|(_, ps)| ps.iter().any(|p| shape_node_transforms_value(graph, *p, seen))),
          _ => false,
        }
      }
      fn encode_type_arg(arg: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
        let expanded = CalcitTypeAnnotation::expand_schema_alias(arg);
        if is_dynamic_expr_type(&expanded)
          || expanded.resolve_to_struct().is_some()
          || expanded.resolve_to_union().is_some()
          || expanded.is_option_type()
        {
          return encoded_wire_value_type();
        }
        match expanded.as_ref() {
          CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(encode_type_arg(inner))),
          CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(encode_type_arg(inner))),
          CalcitTypeAnnotation::Ref(inner, kind) => Arc::new(CalcitTypeAnnotation::Ref(encode_type_arg(inner), *kind)),
          CalcitTypeAnnotation::Tuple(slots) => {
            Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots.iter().map(encode_type_arg).collect())))
          }
          CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(encode_type_arg(k), encode_type_arg(v))),
          _ => arg.clone(),
        }
      }
      let any_transformed = variants
        .iter()
        .any(|(_, payloads)| payloads.iter().any(|p| shape_node_transforms_value(graph, *p, &mut HashSet::new())));
      if type_args.is_empty() {
        if !any_transformed {
          Some(Arc::new(CalcitTypeAnnotation::enum_type(nominal.clone())))
        } else {
          graph_is_closed.then(encoded_wire_value_type)
        }
      } else if !any_transformed {
        Some(Arc::new(CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(type_args.to_vec()))))
      } else if graph_is_closed {
        let encoded_args: Vec<Arc<CalcitTypeAnnotation>> = type_args.iter().map(encode_type_arg).collect();
        let mut generics_subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
        for (g, enc_arg) in nominal.generics().iter().zip(encoded_args.iter()) {
          let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
          generics_subst.insert(Arc::from(bare), enc_arg.clone());
          generics_subst.insert(Arc::from(format!("'{bare}")), enc_arg.clone());
        }
        let mut schema_preserved = nominal.generics().len() == encoded_args.len();
        let mut all_ok = true;
        for (v_tag, payloads) in variants {
          let decl_var = nominal.variants().iter().find(|v| &v.tag == v_tag);
          if decl_var.as_ref().is_none_or(|dv| dv.payload_types().len() != payloads.len()) {
            schema_preserved = false;
          }
          for (p_idx, p) in payloads.iter().enumerate() {
            let Some(actual_enc_ty) = infer_encoded_node_type(graph, *p, graph_is_closed, active_stack, memo, &mut child_cycle) else {
              all_ok = false;
              break;
            };
            if schema_preserved && let Some(dv) = decl_var {
              let expected_enc_ty = dv.payload_types()[p_idx].substitute_type_vars(&generics_subst);
              if CalcitTypeAnnotation::expand_schema_alias(&expected_enc_ty)
                != CalcitTypeAnnotation::expand_schema_alias(&actual_enc_ty)
              {
                schema_preserved = false;
              }
            }
          }
          if !all_ok {
            break;
          }
        }
        if !all_ok {
          None
        } else if schema_preserved {
          Some(Arc::new(CalcitTypeAnnotation::Enum(nominal.clone(), Arc::new(encoded_args))))
        } else {
          Some(encoded_wire_value_type())
        }
      } else {
        None
      }
    }
    Some(DataShapeNode::Union { members, .. }) => {
      let mut member_tys = Vec::with_capacity(members.len());
      let mut ok = true;
      for m in members {
        if let Some(mt) = infer_encoded_node_type(graph, *m, graph_is_closed, active_stack, memo, &mut child_cycle) {
          member_tys.push(mt);
        } else {
          ok = false;
          break;
        }
      }
      if !ok {
        None
      } else {
        let hom = infer_homogeneous_type(member_tys.iter());
        if !is_dynamic_expr_type(&hom) {
          Some(hom)
        } else {
          graph_is_closed.then(encoded_wire_value_type)
        }
      }
    }
    Some(DataShapeNode::FfiResource) => None,
  };
  active_stack.pop();
  if child_cycle.is_none_or(|p| p >= my_pos) {
    memo.insert(node_id, res.clone());
  } else {
    merge_cycle_pos(out_cycle_pos, child_cycle);
  }
  res
}

fn serialize_data_shape_graph_json(graph: &DataShapeGraph) -> String {
  let mut nodes_json = Vec::with_capacity(graph.nodes.len());
  for node in &graph.nodes {
    let entry = match node {
      DataShapeNode::Dynamic => r#"{"k":"dynamic"}"#.to_owned(),
      DataShapeNode::Nil => r#"{"k":"nil"}"#.to_owned(),
      DataShapeNode::Unit => r#"{"k":"unit"}"#.to_owned(),
      DataShapeNode::Bool => r#"{"k":"bool"}"#.to_owned(),
      DataShapeNode::Number => r#"{"k":"number"}"#.to_owned(),
      DataShapeNode::Numeric(kind) => format!(r#"{{"k":"numeric","kind":{}}}"#, json_escape_str(kind.canonical_name())),
      DataShapeNode::String => r#"{"k":"string"}"#.to_owned(),
      DataShapeNode::Symbol => r#"{"k":"symbol"}"#.to_owned(),
      DataShapeNode::Tag => r#"{"k":"tag"}"#.to_owned(),
      DataShapeNode::Buffer => r#"{"k":"buffer"}"#.to_owned(),
      DataShapeNode::CirruQuote => r#"{"k":"quote"}"#.to_owned(),
      DataShapeNode::FfiResource => r#"{"k":"ffi_resource"}"#.to_owned(),
      DataShapeNode::MapOption {
        nominal,
        nominal_path,
        inner,
      } => {
        let enum_id = nominal_path
          .as_ref()
          .map(|(ns, def)| format!("{ns}/{def}"))
          .or_else(|| nominal.definition_ref().map(|r| r.to_string()))
          .unwrap_or_else(|| format!("calcit.core/{}", nominal.name().ref_str()));
        format!(
          r#"{{"k":"map_option","id":{},"name":{},"inner":{inner}}}"#,
          json_escape_str(&enum_id),
          json_escape_str(nominal.name().ref_str()),
        )
      }
      DataShapeNode::List(inner) => format!(r#"{{"k":"list","inner":{inner}}}"#),
      DataShapeNode::Tuple(slots) => {
        let slots_str: Vec<String> = slots.iter().map(usize::to_string).collect();
        format!(r#"{{"k":"tuple","slots":[{}]}}"#, slots_str.join(","))
      }
      DataShapeNode::Set(inner) => format!(r#"{{"k":"set","inner":{inner}}}"#),
      DataShapeNode::Map { key, value } => format!(r#"{{"k":"map","key":{key},"value":{value}}}"#),
      DataShapeNode::Ref(inner) => format!(r#"{{"k":"ref","inner":{inner}}}"#),
      DataShapeNode::Struct {
        nominal,
        nominal_path,
        fields,
        ..
      } => {
        let struct_id = nominal_path
          .as_ref()
          .map(|(ns, def)| format!("{ns}/{def}"))
          .or_else(|| nominal.definition_ref.as_deref().map(str::to_owned))
          .unwrap_or_else(|| nominal.name.ref_str().to_owned());
        let fields_str: Vec<String> = fields
          .iter()
          .map(|(tag, idx)| format!("[{},{}]", json_escape_str(tag.ref_str()), idx))
          .collect();
        let has_defaults = (0..fields.len()).any(|idx| nominal.field_default(idx).is_some());
        if has_defaults {
          let defaults_str: Vec<String> = (0..fields.len())
            .map(|idx| match nominal.field_default(idx) {
              Some(val) => serialize_shape_default_json(val),
              None => "null".to_owned(),
            })
            .collect();
          format!(
            r#"{{"k":"struct","id":{},"name":{},"fields":[{}],"defaults":[{}]}}"#,
            json_escape_str(&struct_id),
            json_escape_str(nominal.name.ref_str()),
            fields_str.join(","),
            defaults_str.join(",")
          )
        } else {
          format!(
            r#"{{"k":"struct","id":{},"name":{},"fields":[{}]}}"#,
            json_escape_str(&struct_id),
            json_escape_str(nominal.name.ref_str()),
            fields_str.join(",")
          )
        }
      }
      DataShapeNode::Enum {
        nominal,
        nominal_path,
        variants,
        ..
      } => {
        let enum_id = nominal_path
          .as_ref()
          .map(|(ns, def)| format!("{ns}/{def}"))
          .or_else(|| nominal.definition_ref().map(|r| r.to_string()))
          .unwrap_or_else(|| nominal.name().ref_str().to_owned());
        let variants_str: Vec<String> = variants
          .iter()
          .map(|(tag, payloads)| {
            let p_str: Vec<String> = payloads.iter().map(usize::to_string).collect();
            format!("[{},[{}]]", json_escape_str(tag.ref_str()), p_str.join(","))
          })
          .collect();
        format!(
          r#"{{"k":"enum","id":{},"name":{},"variants":[{}]}}"#,
          json_escape_str(&enum_id),
          json_escape_str(nominal.name().ref_str()),
          variants_str.join(",")
        )
      }
      DataShapeNode::Union {
        name,
        nominal_path,
        members,
      } => {
        let union_id = nominal_path
          .as_ref()
          .map(|(ns, def)| format!("{ns}/{def}"))
          .unwrap_or_else(|| name.to_string());
        let m_str: Vec<String> = members.iter().map(usize::to_string).collect();
        format!(
          r#"{{"k":"union","id":{},"name":{},"members":[{}]}}"#,
          json_escape_str(&union_id),
          json_escape_str(name),
          m_str.join(",")
        )
      }
    };
    nodes_json.push(entry);
  }
  format!(r#"{{"root":{},"nodes":[{}]}}"#, graph.root, nodes_json.join(","))
}

fn serialize_shape_default_json(value: &Calcit) -> String {
  match value {
    Calcit::Bool(b) => format!(r#"{{"k":"bool","v":{b}}}"#),
    Calcit::Number(n) if n.is_finite() => {
      let normalized = if *n == 0.0 { 0.0 } else { *n };
      format!(r#"{{"k":"number","v":{normalized}}}"#)
    }
    Calcit::Str(s) => format!(r#"{{"k":"string","v":{}}}"#, json_escape_str(s)),
    Calcit::Tag(t) => format!(r#"{{"k":"tag","v":{}}}"#, json_escape_str(t.ref_str())),
    Calcit::Nil => r#"{"k":"nil"}"#.to_owned(),
    Calcit::List(xs) if xs.is_empty() => r#"{"k":"empty_list"}"#.to_owned(),
    Calcit::Map(m) if m.is_empty() => r#"{"k":"empty_map"}"#.to_owned(),
    Calcit::Set(s) if s.is_empty() => r#"{"k":"empty_set"}"#.to_owned(),
    _ => "null".to_owned(),
  }
}

fn json_escape_str(s: &str) -> String {
  let mut out = String::with_capacity(s.len() + 2);
  out.push('"');
  for ch in s.chars() {
    match ch {
      '"' => out.push_str("\\\""),
      '\\' => out.push_str("\\\\"),
      '\n' => out.push_str("\\n"),
      '\r' => out.push_str("\\r"),
      '\t' => out.push_str("\\t"),
      c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
      c => out.push(c),
    }
  }
  out.push('"');
  out
}
