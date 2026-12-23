use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use crate::calcit::type_annotation::CalcitNumericRefinement;
use crate::calcit::{Calcit, CalcitEnumDef, CalcitErr, CalcitErrKind, CalcitStructDef, CalcitStructValue};
use crate::call_stack::CallStackList;
use crate::runner;

use super::native_typed_ir_err;

pub(super) fn eval_parse_cirru_edn_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(native_typed_ir_err(
      CalcitErrKind::Arity,
      format!("parse-cirru-edn-as expected 2 arguments, got {}", args.len()),
      call_stack,
    ));
  }
  let Calcit::Str(text) = &args[0] else {
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "parse-cirru-edn-as expected a string, got :{}",
        crate::calcit::brief_type_of_value(&args[0])
      ),
      call_stack,
      None,
    ));
  };
  let graph = parse_shape_arg(&args[1], "parse-cirru-edn-as", call_stack)?;
  let input = cirru_edn::parse(text.as_ref()).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Syntax,
      format!("parse-cirru-edn-as failed to parse Cirru EDN: {error}"),
      call_stack,
      None,
    )
  })?;
  crate::data::edn_decode::decode(&graph, &input)
    .map_err(|error| CalcitErr::use_msg_stack_location(CalcitErrKind::Type, error.to_string(), call_stack, None))
}

pub(super) fn eval_decode_map_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(native_typed_ir_err(
      CalcitErrKind::Arity,
      format!("decode-map-as expected 2 arguments, got {}", args.len()),
      call_stack,
    ));
  }
  let graph = parse_shape_arg(&args[1], "decode-map-as", call_stack)?;
  crate::data::edn_decode::decode_map(&graph, &args[0]).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("decode-map-as failed at {}: {}", error.path, error.message),
      call_stack,
      None,
    )
  })
}

pub(super) fn eval_encode_map_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(native_typed_ir_err(
      CalcitErrKind::Arity,
      format!("encode-map-as expected 2 arguments, got {}", args.len()),
      call_stack,
    ));
  }
  let graph = parse_shape_arg(&args[1], "encode-map-as", call_stack)?;
  crate::data::map_encode::encode_map(&graph, &args[0]).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("encode-map-as failed at {}: {}", error.path, error.message),
      call_stack,
      None,
    )
  })
}

pub(super) fn eval_parse_json_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(native_typed_ir_err(
      CalcitErrKind::Arity,
      format!("try-parse-json-as expected 2 arguments, got {}", args.len()),
      call_stack,
    ));
  }
  let Calcit::Str(text) = &args[0] else {
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "try-parse-json-as expected a string, got :{}",
        crate::calcit::brief_type_of_value(&args[0])
      ),
      call_stack,
      None,
    ));
  };
  let graph = parse_shape_arg(&args[1], "try-parse-json-as", call_stack)?;
  crate::data::json_codec::parse_json_as(&graph, text.as_ref()).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("try-parse-json-as failed at {}: {}", error.path, error.message),
      call_stack,
      None,
    )
  })
}

pub(super) fn eval_format_cirru_edn_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(native_typed_ir_err(
      CalcitErrKind::Arity,
      format!("format-cirru-edn-as expected 2 arguments, got {}", args.len()),
      call_stack,
    ));
  }
  let graph = parse_shape_arg(&args[1], "format-cirru-edn-as", call_stack)?;
  let formatted = crate::data::edn_codec::format_cirru_edn_as(&graph, &args[0]).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("format-cirru-edn-as failed at {}: {}", error.path, error.message),
      call_stack,
      None,
    )
  })?;
  Ok(Calcit::new_str(formatted))
}

pub(super) fn eval_format_json_as_intrinsic(args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(native_typed_ir_err(
      CalcitErrKind::Arity,
      format!("format-json-as expected 2 arguments, got {}", args.len()),
      call_stack,
    ));
  }
  let graph = parse_shape_arg(&args[1], "format-json-as", call_stack)?;
  let formatted = crate::data::json_codec::format_json_as(&graph, &args[0]).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("format-json-as failed at {}: {}", error.path, error.message),
      call_stack,
      None,
    )
  })?;
  Ok(Calcit::new_str(formatted))
}

fn parse_shape_arg(arg: &Calcit, intrinsic_name: &str, call_stack: &CallStackList) -> Result<DataShapeGraph, CalcitErr> {
  if let Some(handle) = DataShapeGraph::from_calcit_handle(arg) {
    return Ok(handle.as_ref().clone());
  }
  let Calcit::Str(json) = arg else {
    return Err(native_typed_ir_err(
      CalcitErrKind::Unexpected,
      format!("{intrinsic_name} expected serialized DataShapeGraph JSON string, got: {arg}"),
      call_stack,
    ));
  };
  deserialize_data_shape_graph_json(json.as_ref(), call_stack).map_err(|msg| {
    native_typed_ir_err(
      CalcitErrKind::Unexpected,
      format!("{intrinsic_name} failed to deserialize DataShapeGraph: {msg}"),
      call_stack,
    )
  })
}

pub(super) fn deserialize_data_shape_graph_json(json: &str, call_stack: &CallStackList) -> Result<DataShapeGraph, String> {
  let root_val: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
  let root = root_val
    .get("root")
    .and_then(|v| v.as_u64())
    .ok_or_else(|| "missing numeric `root`".to_owned())? as usize;
  let nodes_arr = root_val
    .get("nodes")
    .and_then(|v| v.as_array())
    .ok_or_else(|| "missing `nodes` array".to_owned())?;

  let mut nodes = Vec::with_capacity(nodes_arr.len());
  for (idx, item) in nodes_arr.iter().enumerate() {
    let kind = item
      .get("k")
      .and_then(|v| v.as_str())
      .ok_or_else(|| format!("node #{idx} missing `k`"))?;
    let node = match kind {
      "dynamic" => DataShapeNode::Dynamic,
      "nil" => DataShapeNode::Nil,
      "unit" => DataShapeNode::Unit,
      "bool" => DataShapeNode::Bool,
      "number" => DataShapeNode::Number,
      "numeric" => {
        let name = item
          .get("kind")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} numeric missing `kind`"))?;
        let refinement =
          CalcitNumericRefinement::from_name(name).ok_or_else(|| format!("node #{idx} unknown numeric refinement `{name}`"))?;
        DataShapeNode::Numeric(refinement)
      }
      "string" => DataShapeNode::String,
      "symbol" => DataShapeNode::Symbol,
      "tag" => DataShapeNode::Tag,
      "buffer" => DataShapeNode::Buffer,
      "quote" => DataShapeNode::CirruQuote,
      "ffi_resource" => DataShapeNode::FfiResource,
      "list" => {
        let inner = item
          .get("inner")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} list missing `inner`"))? as usize;
        DataShapeNode::List(inner)
      }
      "set" => {
        let inner = item
          .get("inner")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} set missing `inner`"))? as usize;
        DataShapeNode::Set(inner)
      }
      "ref" => {
        let inner = item
          .get("inner")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} ref missing `inner`"))? as usize;
        DataShapeNode::Ref(inner)
      }
      "tuple" => {
        let slots = item
          .get("slots")
          .and_then(|v| v.as_array())
          .ok_or_else(|| format!("node #{idx} tuple missing `slots`"))?
          .iter()
          .map(|v| {
            v.as_u64()
              .map(|n| n as usize)
              .ok_or_else(|| format!("node #{idx} invalid tuple slot"))
          })
          .collect::<Result<Vec<_>, _>>()?;
        DataShapeNode::Tuple(slots)
      }
      "map" => {
        let key = item
          .get("key")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} map missing `key`"))? as usize;
        let value = item
          .get("value")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} map missing `value`"))? as usize;
        DataShapeNode::Map { key, value }
      }
      "map_option" => {
        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("calcit.core/Option");
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("Option");
        let inner = item
          .get("inner")
          .and_then(|v| v.as_u64())
          .ok_or_else(|| format!("node #{idx} map_option missing `inner`"))? as usize;
        let (nominal, nominal_path) = resolve_shape_enum_def(id, name, &[("none", 0), ("some", 1)], call_stack)?;
        DataShapeNode::MapOption {
          nominal,
          nominal_path,
          inner,
        }
      }
      "struct" => {
        let id = item
          .get("id")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} struct missing `id`"))?;
        let name = item
          .get("name")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} struct missing `name`"))?;
        let fields_arr = item
          .get("fields")
          .and_then(|v| v.as_array())
          .ok_or_else(|| format!("node #{idx} struct missing `fields`"))?;
        let mut fields = Vec::with_capacity(fields_arr.len());
        for f in fields_arr {
          let pair = f.as_array().ok_or_else(|| format!("node #{idx} struct field not array"))?;
          if pair.len() != 2 {
            return Err(format!("node #{idx} struct field pair expected length 2"));
          }
          let tag = pair[0].as_str().ok_or_else(|| format!("node #{idx} struct field tag not string"))?;
          let child = pair[1].as_u64().ok_or_else(|| format!("node #{idx} struct field child not u64"))? as usize;
          fields.push((EdnTag::new(tag), child));
        }
        let field_tags: Vec<EdnTag> = fields.iter().map(|(t, _)| t.clone()).collect();
        let field_defaults = match item.get("defaults") {
          Some(arr) => {
            let defaults_arr = arr.as_array().ok_or_else(|| format!("node #{idx} struct `defaults` not array"))?;
            let mut out = Vec::with_capacity(defaults_arr.len());
            for entry in defaults_arr {
              out.push(parse_shape_default_json(entry, idx)?);
            }
            out
          }
          None => vec![],
        };
        let (nominal, nominal_path) = resolve_shape_struct_def(id, name, &field_tags, &field_defaults, call_stack);
        DataShapeNode::Struct {
          nominal,
          nominal_path,
          type_args: Arc::from([]),
          fields,
        }
      }
      "enum" => {
        let id = item
          .get("id")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} enum missing `id`"))?;
        let name = item
          .get("name")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} enum missing `name`"))?;
        let variants_arr = item
          .get("variants")
          .and_then(|v| v.as_array())
          .ok_or_else(|| format!("node #{idx} enum missing `variants`"))?;
        let mut variants = Vec::with_capacity(variants_arr.len());
        let mut fallback_variants: Vec<(&str, usize)> = Vec::with_capacity(variants_arr.len());
        for v in variants_arr {
          let pair = v.as_array().ok_or_else(|| format!("node #{idx} enum variant not array"))?;
          if pair.len() != 2 {
            return Err(format!("node #{idx} enum variant pair expected length 2"));
          }
          let tag = pair[0].as_str().ok_or_else(|| format!("node #{idx} enum variant tag not string"))?;
          let payloads = pair[1]
            .as_array()
            .ok_or_else(|| format!("node #{idx} enum variant payloads not array"))?
            .iter()
            .map(|p| {
              p.as_u64()
                .map(|n| n as usize)
                .ok_or_else(|| format!("node #{idx} invalid payload idx"))
            })
            .collect::<Result<Vec<_>, _>>()?;
          fallback_variants.push((tag, payloads.len()));
          variants.push((EdnTag::new(tag), payloads));
        }
        let (nominal, nominal_path) = resolve_shape_enum_def(id, name, &fallback_variants, call_stack)?;
        DataShapeNode::Enum {
          nominal,
          nominal_path,
          type_args: Arc::from([]),
          variants,
        }
      }
      "union" => {
        let name = item
          .get("name")
          .and_then(|v| v.as_str())
          .ok_or_else(|| format!("node #{idx} union missing `name`"))?;
        let members = item
          .get("members")
          .and_then(|v| v.as_array())
          .ok_or_else(|| format!("node #{idx} union missing `members`"))?
          .iter()
          .map(|m| {
            m.as_u64()
              .map(|n| n as usize)
              .ok_or_else(|| format!("node #{idx} invalid union member"))
          })
          .collect::<Result<Vec<_>, _>>()?;
        DataShapeNode::Union {
          name: Arc::from(name),
          nominal_path: None,
          members,
        }
      }
      other => return Err(format!("node #{idx} unknown data shape kind `{other}`")),
    };
    nodes.push(node);
  }
  DataShapeGraph::from_nodes(root, nodes).map_err(|e| e.to_string())
}

type NominalPath = (Arc<str>, Arc<str>);

fn parse_shape_default_json(entry: &serde_json::Value, idx: usize) -> Result<Option<Calcit>, String> {
  if entry.is_null() {
    return Ok(None);
  }
  let kind = entry
    .get("k")
    .and_then(|v| v.as_str())
    .ok_or_else(|| format!("node #{idx} struct default missing `k`"))?;
  match kind {
    "bool" => entry
      .get("v")
      .and_then(|v| v.as_bool())
      .map(|b| Some(Calcit::Bool(b)))
      .ok_or_else(|| format!("node #{idx} bool default missing `v`")),
    "number" => entry
      .get("v")
      .and_then(|v| v.as_f64())
      .filter(|n| n.is_finite())
      .map(|n| Some(Calcit::Number(n)))
      .ok_or_else(|| format!("node #{idx} number default missing finite `v`")),
    "string" => entry
      .get("v")
      .and_then(|v| v.as_str())
      .map(|s| Some(Calcit::new_str(s)))
      .ok_or_else(|| format!("node #{idx} string default missing `v`")),
    "tag" => entry
      .get("v")
      .and_then(|v| v.as_str())
      .map(|s| Some(Calcit::tag(s)))
      .ok_or_else(|| format!("node #{idx} tag default missing `v`")),
    "nil" => Ok(Some(Calcit::Nil)),
    "empty_list" => Ok(Some(Calcit::from(vec![]))),
    "empty_map" => Ok(Some(Calcit::Map(Default::default()))),
    "empty_set" => Ok(Some(Calcit::Set(Default::default()))),
    other => Err(format!("node #{idx} unknown struct default kind `{other}`")),
  }
}

fn resolve_shape_struct_def(
  id: &str,
  name: &str,
  field_tags: &[EdnTag],
  field_defaults: &[Option<Calcit>],
  call_stack: &CallStackList,
) -> (Arc<CalcitStructDef>, Option<NominalPath>) {
  if let Some((ns, def_name)) = id.rsplit_once('/') {
    let path = Some((Arc::from(ns), Arc::from(def_name)));
    if let Ok(Calcit::StructDef(live)) = runner::evaluate_symbol_from_program(def_name, ns, None, call_stack) {
      return (live, path);
    }
    let mut def = CalcitStructDef::from_fields(EdnTag::new(name), field_tags.to_vec());
    def.definition_ref = Some(Arc::from(id));
    if field_defaults.iter().any(Option::is_some) {
      def.field_defaults = Arc::new(field_defaults.to_vec());
    }
    return (Arc::new(def), path);
  }
  let mut def = CalcitStructDef::from_fields(EdnTag::new(name), field_tags.to_vec());
  if field_defaults.iter().any(Option::is_some) {
    def.field_defaults = Arc::new(field_defaults.to_vec());
  }
  (Arc::new(def), None)
}

fn resolve_shape_enum_def(
  id: &str,
  name: &str,
  fallback_variants: &[(&str, usize)],
  call_stack: &CallStackList,
) -> Result<(Arc<CalcitEnumDef>, Option<NominalPath>), String> {
  if let Some((ns, def_name)) = id.rsplit_once('/') {
    let path = Some((Arc::from(ns), Arc::from(def_name)));
    if let Ok(Calcit::EnumDef(live)) = runner::evaluate_symbol_from_program(def_name, ns, None, call_stack) {
      return Ok((live, path));
    }
    let synthetic = build_fallback_enum_def(name, Some((ns, def_name)), fallback_variants)?;
    return Ok((Arc::new(synthetic), path));
  }
  let synthetic = build_fallback_enum_def(name, None, fallback_variants)?;
  Ok((Arc::new(synthetic), None))
}

pub(super) fn build_fallback_enum_def(
  name: &str,
  def_ref: Option<(&str, &str)>,
  variants: &[(&str, usize)],
) -> Result<CalcitEnumDef, String> {
  let mut sorted: Vec<(EdnTag, Calcit)> = variants
    .iter()
    .map(|(tag, arity)| {
      let payload_tags: Vec<Calcit> = (0..*arity).map(|_| Calcit::tag("dynamic")).collect();
      (EdnTag::new(*tag), Calcit::from(payload_tags))
    })
    .collect();
  sorted.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  let (fields, values): (Vec<EdnTag>, Vec<Calcit>) = sorted.into_iter().unzip();
  let mut struct_def = CalcitStructDef::from_fields(EdnTag::new(name), fields);
  if let Some((ns, def)) = def_ref {
    struct_def.definition_ref = Some(Arc::from(format!("{ns}/{def}")));
  }
  let proto = CalcitStructValue::from_values(Arc::new(struct_def), values);
  CalcitEnumDef::from_struct(proto)
}
