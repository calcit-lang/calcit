//! Program pre-pass and codec monomorphization planning.

use std::collections::HashMap;
use std::sync::Arc;

use calcit_core::calcit::{CalcitProc, CalcitTypeAnnotation};
use calcit_core::perceus_rc::{PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusProgram};
use calcit_core::typed_ir::TypedLiteral;
use cirru_edn::EdnTag;

use crate::perceus_codegen::{
  LocalEffTypeMap, PerceusCodegenError, TypeRegistry, classify_ownership, extract_applied_type_args, extract_list_elem_type,
  extract_map_kv_types, extract_set_elem_type, resolve_effective_expr_type, resolve_enum_variant_payload_type, resolve_union_def,
  unwrap_schema_alias,
};

use super::data_shape::{ShapeDefault, ShapeGraph, ShapeNode, parse_shape_graph_json, shape_node_to_type_annotation_with_opts};
use super::dispatch::{is_compound_str_format_target, is_numeric_str_format_target};
use super::{
  CodecModulePlan, EdnFormatSpec, EdnShapeDecoderSpec, JsonSerializeSpec, MapDecodeInputKind, MapEncodeTask, MapShapeDecoderSpec,
  MapShapeEncoderSpec, cirru_node_list_type, is_nominal_named, result_str_err_type,
};

pub(crate) fn prepare_codecs_for_program(
  program: &PerceusProgram,
  registry: &mut TypeRegistry,
) -> Result<CodecModulePlan, PerceusCodegenError> {
  let mut plan = CodecModulePlan::default();

  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let owner = format!("{ns}/{def_name}");
      match &def.kind {
        PerceusDefKind::Function(f) => {
          let mut local_types = LocalEffTypeMap::new();
          for p in &f.params {
            scan_type_for_eq(&mut plan, p.ty.as_ref());
            local_types.entry(p.local()).or_default().push(p.ty.clone());
          }
          scan_type_for_eq(&mut plan, f.return_ty.as_ref());
          for expr in &f.body {
            scan_expr_for_codecs(&owner, expr, &mut local_types, &mut plan, registry)?;
          }
        }
        PerceusDefKind::GlobalRef { init, value_ty } => {
          scan_type_for_eq(&mut plan, value_ty.as_ref());
          let mut local_types = LocalEffTypeMap::new();
          scan_expr_for_codecs(&owner, init, &mut local_types, &mut plan, registry)?;
        }
        PerceusDefKind::Const(e) => {
          let mut local_types = LocalEffTypeMap::new();
          scan_expr_for_codecs(&owner, e, &mut local_types, &mut plan, registry)?;
        }
        PerceusDefKind::ImplDef(impl_def) => {
          for (m_tag, m_expr) in &impl_def.methods {
            let m_owner = format!("{owner}.{}", m_tag.ref_str());
            let mut local_types = LocalEffTypeMap::new();
            scan_expr_for_codecs(&m_owner, m_expr, &mut local_types, &mut plan, registry)?;
          }
        }
        _ => {}
      }
    }
  }

  if plan.uses_json_parse {
    let jv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/JsonValue"),
      Arc::new(Vec::new()),
    ));
    registry.collect_type(jv_ty.as_ref());
    registry.collect_type(result_str_err_type(jv_ty).as_ref());
    registry.uses_heap_list = true;
    registry.uses_heap_map = true;
    plan.uses_sb = true;
    registry.intern_string(b"invalid JSON syntax");
  }
  if plan.uses_edn_value_parse {
    let ev_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/EdnValue"),
      Arc::new(Vec::new()),
    ));
    registry.collect_type(ev_ty.as_ref());
    registry.collect_type(result_str_err_type(ev_ty).as_ref());
    registry.uses_heap_list = true;
    registry.uses_heap_set = true;
    registry.uses_heap_map = true;
    plan.uses_cirru_parser = true;
    plan.uses_sb = true;
    plan.uses_edn_eq = true;
    registry.intern_string(b"invalid Cirru EDN syntax");
  }
  if plan.uses_cirru_list_parse {
    let list_ty = cirru_node_list_type();
    registry.collect_type(list_ty.as_ref());
    registry.collect_type(result_str_err_type(list_ty).as_ref());
    registry.uses_heap_list = true;
    plan.uses_cirru_parser = true;
    plan.uses_sb = true;
    registry.intern_string(b"parse-cirru-list failed: invalid Cirru syntax");
  }
  if plan.uses_cirru_quote_parse {
    let quote_ty = Arc::new(CalcitTypeAnnotation::CirruQuote);
    registry.collect_type(quote_ty.as_ref());
    registry.collect_type(result_str_err_type(quote_ty).as_ref());
    plan.uses_cirru_parser = true;
    plan.uses_sb = true;
    registry.intern_string(b"parse-cirru failed: invalid Cirru syntax");
  }
  if plan.uses_cirru_quote_to_list {
    let list_ty = cirru_node_list_type();
    registry.collect_type(list_ty.as_ref());
    registry.uses_heap_list = true;
  }
  if plan.uses_turn_tag || plan.uses_tag_compare {
    registry.ensure_scalar_format_strings();
  }
  if plan.uses_cirru_emit {
    plan.uses_sb = true;
  }
  if plan.uses_cirru_parser {
    plan.uses_sb = true;
    registry.intern_string(b"invalid Cirru EDN syntax");
    registry.intern_string(b"Cirru EDN failed DataShape validation");
    registry.intern_string(b"E_WASM_TARGET: Cirru EDN enum type, variant, or payload does not match the requested type");
    registry.intern_string(b"E_WASM_TARGET: Cirru EDN struct type or fields do not match the requested type");
  }
  if !plan.map_decoders.is_empty() {
    registry.intern_string(b"map value failed DataShape validation");
  }
  if plan.uses_sb {
    for lit in [
      "null", "true", "false", "nil", "&unit", "do ", "\n", " ", ",", ":", "\"", "[", "]", "{", "}", "%{}", "(%{}", "%::", "(%::",
      "[]", "([]", "([])", "{}", "#{}", "(#{}", "(#{})", "(", ")", "({}", "({})", "|", "\"|", " at ", "buf", "&buffer", " 0x", "::",
      "(::", ":: ", "(:: ",
    ] {
      registry.intern_string(lit.as_bytes());
    }
    registry.uses_str_format = true;
    registry.ensure_scalar_format_strings();
  }

  Ok(plan)
}

fn scan_type_for_eq(plan: &mut CodecModulePlan, ty: &CalcitTypeAnnotation) {
  if is_nominal_named(ty, "JsonValue") {
    plan.uses_json_eq = true;
  }
  if is_nominal_named(ty, "EdnValue") {
    plan.uses_edn_eq = true;
  }
  match ty {
    CalcitTypeAnnotation::List(i) | CalcitTypeAnnotation::Set(i) | CalcitTypeAnnotation::Ref(i, _) => {
      scan_type_for_eq(plan, i.as_ref());
    }
    CalcitTypeAnnotation::Map(k, v) => {
      scan_type_for_eq(plan, k.as_ref());
      scan_type_for_eq(plan, v.as_ref());
    }
    CalcitTypeAnnotation::Enum(_, args)
    | CalcitTypeAnnotation::Struct(_, args)
    | CalcitTypeAnnotation::TypeRef(_, args)
    | CalcitTypeAnnotation::Tuple(args) => {
      for a in args.iter() {
        scan_type_for_eq(plan, a.as_ref());
      }
    }
    _ => {}
  }
}

pub(super) fn json_empty_map(ty: &CalcitTypeAnnotation) -> bool {
  extract_map_kv_types(ty).is_some_and(|(key, value)| [key, value].iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)))
}

pub(super) fn json_serializer_key(registry: &TypeRegistry, ty: &CalcitTypeAnnotation, pretty: bool) -> Option<String> {
  let key = if json_empty_map(ty) {
    "empty-map".to_owned()
  } else {
    registry.monomorphized_type_key(ty, 0)?
  };
  Some(format!("json:{}:{key}", if pretty { "pretty" } else { "compact" }))
}

fn register_json_serializer_for_type(
  owner: &str,
  ty: &Arc<CalcitTypeAnnotation>,
  pretty: bool,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  depth: usize,
) -> Result<String, PerceusCodegenError> {
  if depth > 40 {
    return Err(PerceusCodegenError::new(owner, "JSON serializer type nesting exceeded limit"));
  }
  plan.uses_sb = true;
  let norm = unwrap_schema_alias(ty.as_ref()).unwrap_or_else(|| ty.clone());
  registry.collect_type(norm.as_ref());
  if is_nominal_named(norm.as_ref(), "JsonValue") {
    plan.uses_json_fmt_dynamic = true;
    plan.uses_json_eq = true;
  }
  if is_nominal_named(norm.as_ref(), "EdnValue") {
    plan.uses_json_fmt_ev = true;
    plan.uses_edn_eq = true;
  }
  let full_key = json_serializer_key(registry, norm.as_ref(), pretty)
    .ok_or_else(|| PerceusCodegenError::new(owner, format!("cannot serialize non-concrete type `{norm:?}` to JSON")))?;
  if plan.json_serializers.contains_key(&full_key) {
    return Ok(full_key);
  }
  plan.json_serializers.insert(
    full_key.clone(),
    JsonSerializeSpec {
      ty: norm.clone(),
      pretty,
      fn_idx: 0,
    },
  );

  // An uninhabited key or value type leaves no entries to serialize.
  if json_empty_map(norm.as_ref()) {
    registry.intern_string(b"{}");
    return Ok(full_key);
  }

  // Recursively register child types and intern field/variant names.
  if let Some(elem) = extract_list_elem_type(norm.as_ref()).or_else(|| extract_set_elem_type(norm.as_ref())) {
    register_json_serializer_for_type(owner, &elem, pretty, plan, registry, depth + 1)?;
  } else if let Some((kt, vt)) = extract_map_kv_types(norm.as_ref()) {
    let key = unwrap_schema_alias(kt.as_ref()).unwrap_or_else(|| kt.clone());
    if !matches!(
      key.as_ref(),
      CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::String | CalcitTypeAnnotation::Never
    ) {
      return Err(PerceusCodegenError::new(owner, "JSON object keys must be String or Tag"));
    }
    register_json_serializer_for_type(owner, &key, false, plan, registry, depth + 1)?;
    register_json_serializer_for_type(owner, &vt, pretty, plan, registry, depth + 1)?;
  } else if let CalcitTypeAnnotation::Tuple(slots) = norm.as_ref() {
    for s in slots.iter() {
      register_json_serializer_for_type(owner, s, pretty, plan, registry, depth + 1)?;
    }
  } else if let Some(union_def) = resolve_union_def(norm.as_ref()) {
    if let Ok(members) = union_def.checked_members() {
      for member in members {
        register_edn_formatter_for_type(owner, &member.annotation, plan, registry, depth + 1)?;
      }
    }
  } else if let Some(tmpl) = registry.resolve_struct_template(None, norm.as_ref()) {
    let applied = extract_applied_type_args(norm.as_ref());
    let mut bindings = HashMap::new();
    for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), a.clone());
    }
    for f in &tmpl.fields {
      registry.intern_string(f.tag.ref_str().as_bytes());
      let fty = if bindings.is_empty() {
        f.ty.clone()
      } else {
        f.ty.substitute_type_vars(&bindings)
      };
      register_json_serializer_for_type(owner, &fty, pretty, plan, registry, depth + 1)?;
    }
  } else if !is_nominal_named(norm.as_ref(), "JsonValue")
    && !is_nominal_named(norm.as_ref(), "EdnValue")
    && let Some(tmpl) = registry.resolve_enum_template(None, norm.as_ref())
  {
    let applied = extract_applied_type_args(norm.as_ref());
    let mut bindings = HashMap::new();
    for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), a.clone());
    }
    for v in &tmpl.variants {
      registry.intern_string(v.tag.ref_str().as_bytes());
      for pt in &v.payload_types {
        let sub = if bindings.is_empty() {
          pt.clone()
        } else {
          pt.substitute_type_vars(&bindings)
        };
        register_json_serializer_for_type(owner, &sub, pretty, plan, registry, depth + 1)?;
      }
    }
  }
  Ok(full_key)
}

fn register_edn_formatter_for_type(
  owner: &str,
  ty: &Arc<CalcitTypeAnnotation>,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  depth: usize,
) -> Result<String, PerceusCodegenError> {
  register_edn_formatter_for_type_with_mode(owner, ty, false, plan, registry, depth)
}

fn register_edn_formatter_for_type_with_mode(
  owner: &str,
  ty: &Arc<CalcitTypeAnnotation>,
  schema_directed: bool,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  depth: usize,
) -> Result<String, PerceusCodegenError> {
  if depth > 40 {
    return Err(PerceusCodegenError::new(owner, "Cirru EDN formatter type nesting exceeded limit"));
  }
  plan.uses_sb = true;
  let norm = unwrap_schema_alias(ty.as_ref()).unwrap_or_else(|| ty.clone());
  registry.collect_type(norm.as_ref());
  if matches!(norm.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
    || matches!(norm.as_ref(), CalcitTypeAnnotation::Enum(d, args) if args.is_empty() && d.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum"))
  {
    plan.uses_edn_number_format = true;
  }
  if is_nominal_named(norm.as_ref(), "EdnValue") {
    plan.uses_edn_fmt_dynamic = true;
    plan.uses_edn_number_format = true;
    plan.uses_edn_eq = true;
  }
  let base_key = registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(owner, format!("cannot format non-concrete type `{norm:?}` to Cirru EDN")))?;
  let prefix = if schema_directed { "edn_as" } else { "edn" };
  let full_key = format!("{prefix}:{base_key}");
  if plan.edn_formatters.contains_key(&full_key) {
    return Ok(full_key);
  }
  plan.edn_formatters.insert(
    full_key.clone(),
    EdnFormatSpec {
      ty: norm.clone(),
      schema_directed,
      fn_idx: 0,
    },
  );

  if schema_directed && norm.is_option_type() {
    if let Some(inner) = extract_applied_type_args(norm.as_ref()).into_iter().next() {
      register_edn_formatter_for_type_with_mode(owner, &inner, true, plan, registry, depth + 1)?;
    }
    return Ok(full_key);
  }

  if let CalcitTypeAnnotation::Nullable(inner) = norm.as_ref() {
    register_edn_formatter_for_type_with_mode(owner, inner, schema_directed, plan, registry, depth + 1)?;
  } else if let Some(elem) = extract_list_elem_type(norm.as_ref()).or_else(|| extract_set_elem_type(norm.as_ref())) {
    register_edn_formatter_for_type_with_mode(owner, &elem, schema_directed, plan, registry, depth + 1)?;
  } else if let Some((kt, vt)) = extract_map_kv_types(norm.as_ref()) {
    register_edn_formatter_for_type_with_mode(owner, &kt, schema_directed, plan, registry, depth + 1)?;
    register_edn_formatter_for_type_with_mode(owner, &vt, schema_directed, plan, registry, depth + 1)?;
  } else if let CalcitTypeAnnotation::Tuple(slots) = norm.as_ref() {
    for s in slots.iter() {
      register_edn_formatter_for_type_with_mode(owner, s, schema_directed, plan, registry, depth + 1)?;
    }
  } else if let Some(union_def) = resolve_union_def(norm.as_ref()) {
    if let Ok(members) = union_def.checked_members() {
      for member in members {
        register_edn_formatter_for_type_with_mode(owner, &member.annotation, schema_directed, plan, registry, depth + 1)?;
      }
    }
  } else if let Some(tmpl) = registry.resolve_struct_template(None, norm.as_ref()) {
    let short_name = tmpl.base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(&tmpl.base_key);
    registry.intern_string(format!("'{short_name}").as_bytes());
    let applied = extract_applied_type_args(norm.as_ref());
    let mut bindings = HashMap::new();
    for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), a.clone());
    }
    for f in &tmpl.fields {
      registry.intern_string(format!(":{}", f.tag.ref_str()).as_bytes());
      let fty = if bindings.is_empty() {
        f.ty.clone()
      } else {
        f.ty.substitute_type_vars(&bindings)
      };
      let fty_norm = unwrap_schema_alias(fty.as_ref()).unwrap_or_else(|| fty.clone());
      if schema_directed && fty_norm.is_option_type() {
        if let Some(inner) = extract_applied_type_args(fty_norm.as_ref()).into_iter().next() {
          register_edn_formatter_for_type_with_mode(owner, &inner, true, plan, registry, depth + 1)?;
        }
      } else {
        register_edn_formatter_for_type_with_mode(owner, &fty, schema_directed, plan, registry, depth + 1)?;
      }
    }
  } else if !is_nominal_named(norm.as_ref(), "EdnValue")
    && let Some(tmpl) = registry.resolve_enum_template(None, norm.as_ref())
  {
    let short_name = tmpl.base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(&tmpl.base_key);
    registry.intern_string(format!("'{short_name}").as_bytes());
    let applied = extract_applied_type_args(norm.as_ref());
    let mut bindings = HashMap::new();
    for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), a.clone());
    }
    for v in &tmpl.variants {
      registry.intern_string(format!("'{}", v.tag.ref_str()).as_bytes());
      registry.intern_string(format!(":{}", v.tag.ref_str()).as_bytes());
      for pt in &v.payload_types {
        let sub = if bindings.is_empty() {
          pt.clone()
        } else {
          pt.substitute_type_vars(&bindings)
        };
        register_edn_formatter_for_type_with_mode(owner, &sub, schema_directed, plan, registry, depth + 1)?;
      }
    }
  }
  Ok(full_key)
}

pub(super) fn option_needs_tagged_some(graph: &ShapeGraph, inner: usize) -> bool {
  match graph.nodes.get(inner) {
    Some(ShapeNode::Nil | ShapeNode::MapOption { .. }) => true,
    Some(ShapeNode::Enum { id, name, .. }) => {
      matches!(id.as_str(), "calcit.core/Option" | "Option") || (id.is_empty() && name == "Option")
    }
    _ => false,
  }
}

fn prepare_shape_graph_types(
  owner: &str,
  graph: &ShapeGraph,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<Vec<Arc<CalcitTypeAnnotation>>, PerceusCodegenError> {
  prepare_shape_graph_types_with_opts(owner, graph, plan, registry, false)
}

fn prepare_shape_graph_types_with_opts(
  owner: &str,
  graph: &ShapeGraph,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  allow_ref: bool,
) -> Result<Vec<Arc<CalcitTypeAnnotation>>, PerceusCodegenError> {
  let mut node_types = Vec::with_capacity(graph.nodes.len());
  for idx in 0..graph.nodes.len() {
    let ty = shape_node_to_type_annotation_with_opts(graph, idx, registry, 0, allow_ref)
      .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
    registry.collect_type(ty.as_ref());
    scan_type_for_eq(plan, ty.as_ref());
    match &graph.nodes[idx] {
      ShapeNode::MapOption { inner, .. } => {
        if option_needs_tagged_some(graph, *inner) {
          registry.uses_heap_list = true;
          registry.intern_string(b"some");
        }
      }
      ShapeNode::List(inner) => {
        let inner_ty = shape_node_to_type_annotation_with_opts(graph, *inner, registry, 0, allow_ref)
          .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        if classify_ownership(inner_ty.as_ref()).is_heap_managed() {
          registry.uses_heap_list = true;
        }
      }
      ShapeNode::Set(inner) => {
        let inner_ty = shape_node_to_type_annotation_with_opts(graph, *inner, registry, 0, allow_ref)
          .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        if classify_ownership(inner_ty.as_ref()).is_heap_managed() {
          registry.uses_heap_set = true;
        }
      }
      ShapeNode::Map { key, value } => {
        let kt = shape_node_to_type_annotation_with_opts(graph, *key, registry, 0, allow_ref)
          .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        let vt = shape_node_to_type_annotation_with_opts(graph, *value, registry, 0, allow_ref)
          .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        if classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed() {
          registry.uses_heap_map = true;
        }
      }
      ShapeNode::Struct {
        id,
        name,
        fields,
        defaults,
      } => {
        registry.intern_string(format!("'{name}").as_bytes());
        registry.intern_string(format!(":{name}").as_bytes());
        if !id.is_empty() {
          registry.intern_string(format!("'{id}").as_bytes());
          registry.intern_string(format!(":{id}").as_bytes());
        }
        for (fname, _) in fields {
          registry.intern_tag(&EdnTag::new(fname.as_str()));
          registry.intern_string(fname.as_bytes());
          registry.intern_string(format!(":{fname}").as_bytes());
          registry.intern_string(format!("|{fname}").as_bytes());
        }
        for def in defaults.iter().flatten() {
          match def {
            ShapeDefault::String(s) => {
              registry.intern_string(s.as_bytes());
            }
            ShapeDefault::Tag(t) => {
              registry.intern_tag(&EdnTag::new(t.as_str()));
            }
            _ => {}
          }
        }
      }
      ShapeNode::Enum { id, name, variants } => {
        if (matches!(id.as_str(), "calcit.core/Option" | "Option") || (id.is_empty() && name == "Option"))
          && let Some(some_inner) = variants.iter().find(|(v, _)| v == "some").and_then(|(_, ps)| ps.first().copied())
          && option_needs_tagged_some(graph, some_inner)
        {
          registry.uses_heap_list = true;
          registry.intern_string(b"some");
        }
        if is_nominal_named(ty.as_ref(), "EdnValue") {
          plan.uses_edn_value_parse = true;
        }
        if is_nominal_named(ty.as_ref(), "JsonValue") {
          plan.uses_json_parse = true;
        }
        registry.intern_string(format!("'{name}").as_bytes());
        registry.intern_string(format!(":{name}").as_bytes());
        if !id.is_empty() {
          registry.intern_string(format!("'{id}").as_bytes());
          registry.intern_string(format!(":{id}").as_bytes());
        }
        for (vname, _) in variants {
          registry.intern_tag(&EdnTag::new(vname.as_str()));
          registry.intern_string(vname.as_bytes());
          registry.intern_string(format!("'{vname}").as_bytes());
          registry.intern_string(format!(":{vname}").as_bytes());
        }
      }
      ShapeNode::Union { members, .. } => {
        for &m_idx in members {
          let m_ty = shape_node_to_type_annotation_with_opts(graph, m_idx, registry, 0, allow_ref)
            .map_err(|msg| PerceusCodegenError::new(owner, msg))?;
          if classify_ownership(m_ty.as_ref()).is_scalar() {
            registry.register_union_scalar_any_box(m_ty.as_ref());
          }
        }
      }
      _ => {}
    }
    node_types.push(ty);
  }
  if let Some(root_ty) = node_types.get(graph.root).cloned() {
    registry.collect_type(result_str_err_type(root_ty).as_ref());
  }
  Ok(node_types)
}

fn register_edn_shape_decoder(
  owner: &str,
  shape_json: &str,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  plan.uses_cirru_parser = true;
  plan.uses_sb = true;
  if plan.edn_decoders.contains_key(shape_json) {
    return Ok(());
  }
  let graph = parse_shape_graph_json(shape_json).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
  if graph.nodes.iter().any(|n| matches!(n, ShapeNode::CirruQuote)) {
    plan.uses_cirru_quote_parse = true;
  }
  let node_types = prepare_shape_graph_types(owner, &graph, plan, registry)?;
  let node_count = graph.nodes.len();
  plan.edn_decoders.insert(
    shape_json.to_owned(),
    EdnShapeDecoderSpec {
      shape_json: shape_json.to_owned(),
      graph,
      node_types,
      node_fn_indices: vec![0; node_count],
      entry_try_fn_idx: 0,
    },
  );
  Ok(())
}

pub(super) fn classify_map_decode_input(
  owner: &str,
  input_ty: &CalcitTypeAnnotation,
) -> Result<(String, MapDecodeInputKind), PerceusCodegenError> {
  if let Some(exp) = unwrap_schema_alias(input_ty) {
    return classify_map_decode_input(owner, exp.as_ref());
  }
  if is_nominal_named(input_ty, "JsonValue") {
    return Ok(("jv".to_owned(), MapDecodeInputKind::JsonValue));
  }
  if is_nominal_named(input_ty, "EdnValue") {
    return Ok(("ev".to_owned(), MapDecodeInputKind::EdnValue));
  }
  if let Some((kt, vt)) = extract_map_kv_types(input_ty) {
    let k_str = format!("{kt:?}");
    let v_str = format!("{vt:?}");
    return Ok((
      format!("map:{k_str}->{v_str}"),
      MapDecodeInputKind::TypedMap { key_ty: kt, val_ty: vt },
    ));
  }
  if let Some(et) = extract_list_elem_type(input_ty)
    && classify_map_decode_input(owner, et.as_ref()).is_ok()
  {
    return Ok((format!("list:{et:?}"), MapDecodeInputKind::TypedList { elem_ty: et }));
  }
  Err(PerceusCodegenError::new(
    owner,
    format!(
      "`decode-map-as` / `try-decode-map-as` on Perceus WASM requires a concrete `JsonValue`, `EdnValue`, or `Map` input, got `{input_ty:?}`"
    ),
  ))
}

fn register_map_shape_decoder(
  owner: &str,
  input_ty: &CalcitTypeAnnotation,
  shape_json: &str,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<String, PerceusCodegenError> {
  let graph = parse_shape_graph_json(shape_json).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
  register_map_shape_decoder_graph(owner, input_ty, shape_json, graph, false, plan, registry)
}

fn register_map_shape_decoder_graph(
  owner: &str,
  input_ty: &CalcitTypeAnnotation,
  shape_key: &str,
  graph: ShapeGraph,
  strict_struct_fields: bool,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<String, PerceusCodegenError> {
  let (in_tag, input_kind) = classify_map_decode_input(owner, input_ty)?;
  let key = if strict_struct_fields {
    format!("{in_tag}_strict::{shape_key}")
  } else {
    format!("{in_tag}::{shape_key}")
  };
  if plan.map_decoders.contains_key(&key) {
    return Ok(key);
  }
  let node_types = prepare_shape_graph_types(owner, &graph, plan, registry)?;
  let mut child_key_decoder_key = None;
  let mut child_val_decoder_key = None;
  let mut child_node_decoders = HashMap::new();
  let mut child_union_member_decoders = Vec::new();
  let mut child_union_val_decoders: HashMap<usize, Vec<(Arc<CalcitTypeAnnotation>, String)>> = HashMap::new();
  let flatten_union_members = |graph: &ShapeGraph, root_members: &[usize]| -> Vec<usize> {
    let mut out = Vec::new();
    let mut stack: Vec<usize> = root_members.iter().rev().copied().collect();
    let mut seen = std::collections::HashSet::new();
    while let Some(idx) = stack.pop() {
      if !seen.insert(idx) {
        continue;
      }
      if let ShapeNode::Union { members, .. } = &graph.nodes[idx] {
        for &m in members.iter().rev() {
          stack.push(m);
        }
      } else {
        out.push(idx);
      }
    }
    out
  };
  if let MapDecodeInputKind::TypedMap { key_ty, val_ty } = &input_kind {
    match &graph.nodes[graph.root] {
      ShapeNode::Map {
        key: k_node,
        value: v_node,
      } => {
        let k_node = *k_node;
        let v_node = *v_node;
        let target_map_key = registry.monomorphized_type_key(node_types[graph.root].as_ref(), 0);
        let in_map_key = registry.monomorphized_type_key(&CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone()), 0);
        if target_map_key != in_map_key {
          let target_k_ty = &node_types[k_node];
          let target_v_ty = &node_types[v_node];
          if classify_ownership(target_k_ty.as_ref()).is_heap_managed() || classify_ownership(target_v_ty.as_ref()).is_heap_managed() {
            registry.uses_heap_map = true;
          }
          scan_type_for_eq(plan, target_k_ty.as_ref());
          if registry.monomorphized_type_key(key_ty.as_ref(), 0) != registry.monomorphized_type_key(target_k_ty.as_ref(), 0)
            && classify_map_decode_input(owner, key_ty.as_ref()).is_ok()
          {
            let sub_graph = ShapeGraph {
              nodes: graph.nodes.clone(),
              root: k_node,
            };
            let sub_shape_key = format!("{shape_key}#node:{k_node}");
            child_key_decoder_key = Some(register_map_shape_decoder_graph(
              owner,
              key_ty.as_ref(),
              &sub_shape_key,
              sub_graph,
              strict_struct_fields,
              plan,
              registry,
            )?);
          }
          if classify_map_decode_input(owner, val_ty.as_ref()).is_ok() {
            let sub_graph = ShapeGraph {
              nodes: graph.nodes.clone(),
              root: v_node,
            };
            let sub_shape_key = format!("{shape_key}#node:{v_node}");
            child_val_decoder_key = Some(register_map_shape_decoder_graph(
              owner,
              val_ty.as_ref(),
              &sub_shape_key,
              sub_graph,
              strict_struct_fields,
              plan,
              registry,
            )?);
          }
        }
      }
      ShapeNode::Struct { fields, .. } => {
        if classify_map_decode_input(owner, val_ty.as_ref()).is_ok() {
          let field_nodes: Vec<usize> = fields.iter().map(|(_, idx)| *idx).collect();
          for fnode in field_nodes {
            if let std::collections::hash_map::Entry::Vacant(e) = child_node_decoders.entry(fnode) {
              let sub_graph = ShapeGraph {
                nodes: graph.nodes.clone(),
                root: fnode,
              };
              let sub_shape_key = format!("{shape_key}#node:{fnode}");
              let ck = register_map_shape_decoder_graph(
                owner,
                val_ty.as_ref(),
                &sub_shape_key,
                sub_graph,
                strict_struct_fields,
                plan,
                registry,
              )?;
              e.insert(ck);
            }
          }
        }
      }
      ShapeNode::Union { members, .. } => {
        let flat = flatten_union_members(&graph, members);
        for m_idx in flat {
          if matches!(graph.nodes[m_idx], ShapeNode::Struct { .. } | ShapeNode::Map { .. }) {
            let sub_graph = ShapeGraph {
              nodes: graph.nodes.clone(),
              root: m_idx,
            };
            let sub_shape_key = format!("{shape_key}#node:{m_idx}");
            let ck =
              register_map_shape_decoder_graph(owner, input_ty, &sub_shape_key, sub_graph, strict_struct_fields, plan, registry)?;
            child_union_member_decoders.push((m_idx, ck));
          }
        }
      }
      _ => {}
    }
    if let Some(val_union) = resolve_union_def(val_ty.as_ref())
      && let Ok(members) = val_union.checked_members()
    {
      for (node_idx, node) in graph.nodes.iter().enumerate() {
        if node_idx == graph.root {
          continue;
        }
        let mut entries: Vec<(Arc<CalcitTypeAnnotation>, String)> = Vec::new();
        for member in &members {
          let m_ty = &member.annotation;
          let can_decode = match node {
            ShapeNode::Struct { .. } | ShapeNode::Map { .. } => {
              extract_map_kv_types(m_ty.as_ref()).is_some()
                || is_nominal_named(m_ty.as_ref(), "JsonValue")
                || is_nominal_named(m_ty.as_ref(), "EdnValue")
            }
            ShapeNode::List(_) => {
              extract_list_elem_type(m_ty.as_ref()).is_some()
                || is_nominal_named(m_ty.as_ref(), "JsonValue")
                || is_nominal_named(m_ty.as_ref(), "EdnValue")
            }
            _ => is_nominal_named(m_ty.as_ref(), "JsonValue") || is_nominal_named(m_ty.as_ref(), "EdnValue"),
          };
          if can_decode && classify_map_decode_input(owner, m_ty.as_ref()).is_ok() {
            let sub_graph = ShapeGraph {
              nodes: graph.nodes.clone(),
              root: node_idx,
            };
            let sub_shape_key = format!("{shape_key}#node:{node_idx}");
            let ck = register_map_shape_decoder_graph(
              owner,
              m_ty.as_ref(),
              &sub_shape_key,
              sub_graph,
              strict_struct_fields,
              plan,
              registry,
            )?;
            entries.push((m_ty.clone(), ck));
          }
        }
        if !entries.is_empty() {
          child_union_val_decoders.insert(node_idx, entries);
        }
      }
    }
  } else if let MapDecodeInputKind::TypedList { elem_ty } = &input_kind {
    match &graph.nodes[graph.root] {
      ShapeNode::List(elem_node) => {
        let elem_node = *elem_node;
        let target_list_key = registry.monomorphized_type_key(node_types[graph.root].as_ref(), 0);
        let in_list_key = registry.monomorphized_type_key(&CalcitTypeAnnotation::List(elem_ty.clone()), 0);
        if target_list_key != in_list_key {
          let target_e_ty = &node_types[elem_node];
          if classify_ownership(target_e_ty.as_ref()).is_heap_managed() {
            registry.uses_heap_list = true;
          }
          if classify_map_decode_input(owner, elem_ty.as_ref()).is_ok() {
            let sub_graph = ShapeGraph {
              nodes: graph.nodes.clone(),
              root: elem_node,
            };
            let sub_shape_key = format!("{shape_key}#node:{elem_node}");
            child_val_decoder_key = Some(register_map_shape_decoder_graph(
              owner,
              elem_ty.as_ref(),
              &sub_shape_key,
              sub_graph,
              strict_struct_fields,
              plan,
              registry,
            )?);
          }
        }
      }
      ShapeNode::Union { members, .. } => {
        let flat = flatten_union_members(&graph, members);
        for m_idx in flat {
          if matches!(graph.nodes[m_idx], ShapeNode::List(_)) {
            let sub_graph = ShapeGraph {
              nodes: graph.nodes.clone(),
              root: m_idx,
            };
            let sub_shape_key = format!("{shape_key}#node:{m_idx}");
            let ck =
              register_map_shape_decoder_graph(owner, input_ty, &sub_shape_key, sub_graph, strict_struct_fields, plan, registry)?;
            child_union_member_decoders.push((m_idx, ck));
          }
        }
      }
      _ => {}
    }
  }
  let node_count = graph.nodes.len();
  plan.map_decoders.insert(
    key.clone(),
    MapShapeDecoderSpec {
      key: key.clone(),
      input_kind,
      strict_struct_fields,
      graph,
      node_types,
      node_fn_indices: vec![0; node_count],
      entry_try_fn_idx: 0,
      child_key_decoder_key,
      child_val_decoder_key,
      child_node_decoders,
      child_union_member_decoders,
      child_union_val_decoders,
    },
  );
  Ok(key)
}

pub(super) fn map_encoder_spec_key(
  owner: &str,
  out_ty: &CalcitTypeAnnotation,
  shape_json: &str,
  registry: &TypeRegistry,
) -> Result<String, PerceusCodegenError> {
  let out_norm = unwrap_schema_alias(out_ty).unwrap_or_else(|| Arc::new(out_ty.clone()));
  let out_key = registry
    .monomorphized_type_key(out_norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(owner, format!("cannot encode-map-as to non-concrete output type `{out_norm:?}`")))?;
  Ok(format!("enc::{out_key}::{shape_json}"))
}

#[allow(clippy::too_many_arguments)]
fn collect_map_encode_task(
  owner: &str,
  graph: &ShapeGraph,
  node_in_types: &[Arc<CalcitTypeAnnotation>],
  node_idx: usize,
  raw_out_ty: &Arc<CalcitTypeAnnotation>,
  tasks: &mut Vec<MapEncodeTask>,
  task_lookup: &mut HashMap<(usize, String), usize>,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
  depth: usize,
) -> Result<usize, PerceusCodegenError> {
  if depth > 64 {
    return Err(PerceusCodegenError::new(owner, "encode-map-as DataShape nesting exceeded limit"));
  }
  let out_ty = unwrap_schema_alias(raw_out_ty.as_ref()).unwrap_or_else(|| raw_out_ty.clone());
  registry.collect_type(out_ty.as_ref());
  scan_type_for_eq(plan, out_ty.as_ref());
  let out_key = registry
    .monomorphized_type_key(out_ty.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(owner, format!("non-concrete encode-map-as target `{out_ty:?}`")))?;
  if let Some(&existing) = task_lookup.get(&(node_idx, out_key.clone())) {
    return Ok(existing);
  }
  let in_ty = unwrap_schema_alias(node_in_types[node_idx].as_ref()).unwrap_or_else(|| node_in_types[node_idx].clone());
  registry.collect_type(in_ty.as_ref());
  let task_idx = tasks.len();
  tasks.push(MapEncodeTask {
    node_idx,
    in_ty: in_ty.clone(),
    out_ty: out_ty.clone(),
    fn_idx: 0,
  });
  task_lookup.insert((node_idx, out_key), task_idx);

  let node = &graph.nodes[node_idx];
  if is_nominal_named(out_ty.as_ref(), "EdnValue") {
    let ev_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/EdnValue"),
      Arc::new(Vec::new()),
    ));
    registry.collect_type(ev_ty.as_ref());
    registry.uses_heap_list = true;
    registry.uses_heap_set = true;
    registry.uses_heap_map = true;
    plan.uses_edn_eq = true;
    let tag_names: Vec<String> = registry.tag_ids.keys().cloned().collect();
    for t in tag_names {
      registry.intern_string(t.as_bytes());
    }
    registry.intern_string(b"");
    if is_nominal_named(in_ty.as_ref(), "EdnValue") {
      return Ok(task_idx);
    }
    match node {
      ShapeNode::Ref(inner) | ShapeNode::MapOption { inner, .. } | ShapeNode::List(inner) | ShapeNode::Set(inner) => {
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          *inner,
          &ev_ty,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      }
      ShapeNode::Tuple(slots) => {
        for &s in slots {
          collect_map_encode_task(
            owner,
            graph,
            node_in_types,
            s,
            &ev_ty,
            tasks,
            task_lookup,
            plan,
            registry,
            depth + 1,
          )?;
        }
      }
      ShapeNode::Map { key, value } => {
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          *key,
          &ev_ty,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          *value,
          &ev_ty,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      }
      ShapeNode::Struct { fields, .. } => {
        for (fname, fnode) in fields {
          registry.intern_string(fname.as_bytes());
          let actual = match graph.nodes[*fnode] {
            ShapeNode::MapOption { inner, .. } => inner,
            _ => *fnode,
          };
          collect_map_encode_task(
            owner,
            graph,
            node_in_types,
            actual,
            &ev_ty,
            tasks,
            task_lookup,
            plan,
            registry,
            depth + 1,
          )?;
        }
      }
      ShapeNode::Enum { variants, .. } => {
        for (vname, payloads) in variants {
          registry.intern_string(vname.as_bytes());
          for &p in payloads {
            collect_map_encode_task(
              owner,
              graph,
              node_in_types,
              p,
              &ev_ty,
              tasks,
              task_lookup,
              plan,
              registry,
              depth + 1,
            )?;
          }
        }
      }
      ShapeNode::Union { members, .. } => {
        for &m in members {
          collect_map_encode_task(
            owner,
            graph,
            node_in_types,
            m,
            &ev_ty,
            tasks,
            task_lookup,
            plan,
            registry,
            depth + 1,
          )?;
        }
      }
      _ => {}
    }
    return Ok(task_idx);
  }

  match node {
    ShapeNode::Ref(inner) => {
      let CalcitTypeAnnotation::Ref(out_inner, _) = out_ty.as_ref() else {
        return Err(PerceusCodegenError::new(
          owner,
          format!("expected Ref output for Ref shape, got `{out_ty:?}`"),
        ));
      };
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *inner,
        out_inner,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
    }
    ShapeNode::List(inner) => {
      let out_elem = extract_list_elem_type(out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("expected List output for List shape, got `{out_ty:?}`")))?;
      if classify_ownership(out_elem.as_ref()).is_heap_managed() {
        registry.uses_heap_list = true;
      }
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *inner,
        &out_elem,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
    }
    ShapeNode::Set(inner) => {
      let out_elem = extract_set_elem_type(out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("expected Set output for Set shape, got `{out_ty:?}`")))?;
      if classify_ownership(out_elem.as_ref()).is_heap_managed() {
        registry.uses_heap_set = true;
      }
      scan_type_for_eq(plan, out_elem.as_ref());
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *inner,
        &out_elem,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
    }
    ShapeNode::Map { key, value } => {
      let (out_k, out_v) = extract_map_kv_types(out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("expected Map output for Map shape, got `{out_ty:?}`")))?;
      if classify_ownership(out_k.as_ref()).is_heap_managed() || classify_ownership(out_v.as_ref()).is_heap_managed() {
        registry.uses_heap_map = true;
      }
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *key,
        &out_k,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
      collect_map_encode_task(
        owner,
        graph,
        node_in_types,
        *value,
        &out_v,
        tasks,
        task_lookup,
        plan,
        registry,
        depth + 1,
      )?;
    }
    ShapeNode::Tuple(slots) => {
      let CalcitTypeAnnotation::Tuple(out_slots) = out_ty.as_ref() else {
        return Err(PerceusCodegenError::new(
          owner,
          format!("expected Tuple output for Tuple shape, got `{out_ty:?}`"),
        ));
      };
      if out_slots.len() != slots.len() {
        return Err(PerceusCodegenError::new(owner, "Tuple arity mismatch in encode-map-as"));
      }
      for (&s, out_s) in slots.iter().zip(out_slots.iter()) {
        collect_map_encode_task(owner, graph, node_in_types, s, out_s, tasks, task_lookup, plan, registry, depth + 1)?;
      }
    }
    ShapeNode::Struct { fields, .. } => {
      let (out_k, out_v) = extract_map_kv_types(out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("expected Map output for Struct encode-map-as, got `{out_ty:?}`")))?;
      let use_str_keys = match out_k.as_ref() {
        CalcitTypeAnnotation::Tag => false,
        CalcitTypeAnnotation::String => true,
        _ => {
          return Err(PerceusCodegenError::new(
            owner,
            format!("expected Tag or String map key for Struct encode-map-as, got `{out_k:?}`"),
          ));
        }
      };
      if use_str_keys || classify_ownership(out_v.as_ref()).is_heap_managed() {
        registry.uses_heap_map = true;
      }
      for (fname, fnode) in fields {
        if use_str_keys {
          registry.intern_string(fname.as_bytes());
        } else {
          registry.intern_tag(&EdnTag::new(fname.as_str()));
        }
        let actual = match graph.nodes[*fnode] {
          ShapeNode::MapOption { inner, .. }
            if !(is_nominal_named(out_v.as_ref(), "EdnValue") && option_needs_tagged_some(graph, inner)) =>
          {
            inner
          }
          _ => *fnode,
        };
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          actual,
          &out_v,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      }
    }
    ShapeNode::Enum { variants, .. } => {
      let out_tmpl = registry
        .resolve_enum_template(None, out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(owner, format!("missing Enum template for `{out_ty:?}` in encode-map-as")))?;
      let applied = extract_applied_type_args(out_ty.as_ref());
      let mut bindings = HashMap::new();
      for (g, a) in out_tmpl.generics.iter().zip(applied.iter()) {
        bindings.insert(g.clone(), a.clone());
      }
      for (vname, payloads) in variants {
        if let Some(ov) = out_tmpl.variants.iter().find(|v| v.tag.ref_str() == vname.as_str()) {
          for (&pnode, opt_ty) in payloads.iter().zip(ov.payload_types.iter()) {
            let sub = if bindings.is_empty() {
              opt_ty.clone()
            } else {
              opt_ty.substitute_type_vars(&bindings)
            };
            collect_map_encode_task(
              owner,
              graph,
              node_in_types,
              pnode,
              &sub,
              tasks,
              task_lookup,
              plan,
              registry,
              depth + 1,
            )?;
          }
        }
      }
    }
    ShapeNode::MapOption { inner, .. } => {
      if out_ty.is_option_type() {
        let applied = extract_applied_type_args(out_ty.as_ref());
        let inner_out = applied
          .first()
          .ok_or_else(|| PerceusCodegenError::new(owner, format!("Option output missing inner type for `{out_ty:?}`")))?;
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          *inner,
          inner_out,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      } else {
        return Err(PerceusCodegenError::new(
          owner,
          format!("expected Option output for MapOption encode-map-as, got `{out_ty:?}`"),
        ));
      }
    }
    ShapeNode::Union { members, .. } => {
      for &m in members {
        collect_map_encode_task(
          owner,
          graph,
          node_in_types,
          m,
          &out_ty,
          tasks,
          task_lookup,
          plan,
          registry,
          depth + 1,
        )?;
      }
    }
    _ => {}
  }
  Ok(task_idx)
}

fn register_map_shape_encoder(
  owner: &str,
  out_ty: &Arc<CalcitTypeAnnotation>,
  shape_json: &str,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<String, PerceusCodegenError> {
  let out_norm = unwrap_schema_alias(out_ty.as_ref()).unwrap_or_else(|| out_ty.clone());
  registry.collect_type(out_norm.as_ref());
  let key = map_encoder_spec_key(owner, out_norm.as_ref(), shape_json, registry)?;
  if plan.map_encoders.contains_key(&key) {
    return Ok(key);
  }
  let graph =
    parse_shape_graph_json(shape_json).map_err(|err| PerceusCodegenError::new(owner, format!("invalid DataShape JSON: {err}")))?;
  let node_in_types = prepare_shape_graph_types_with_opts(owner, &graph, plan, registry, true)?;
  let mut tasks = Vec::new();
  let mut task_lookup = HashMap::new();
  let root_task_idx = collect_map_encode_task(
    owner,
    &graph,
    &node_in_types,
    graph.root,
    &out_norm,
    &mut tasks,
    &mut task_lookup,
    plan,
    registry,
    0,
  )?;
  plan.map_encoders.insert(
    key.clone(),
    MapShapeEncoderSpec {
      graph,
      node_in_types,
      tasks,
      task_lookup,
      root_task_idx,
      entry_fn_idx: 0,
    },
  );
  Ok(key)
}

fn scan_expr_for_codecs(
  owner: &str,
  expr: &PerceusExpr,
  local_types: &mut LocalEffTypeMap,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  let eff_ty = resolve_effective_expr_type(expr, local_types);
  scan_type_for_eq(plan, eff_ty.as_ref());

  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      scan_expr_for_codecs(owner, body, local_types, plan, registry)?;
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_eff = resolve_effective_expr_type(init, local_types);
      scan_expr_for_codecs(owner, init, local_types, plan, registry)?;
      let key = binding.local();
      local_types.entry(key.clone()).or_default().push(init_eff);
      for b in body {
        scan_expr_for_codecs(owner, b, local_types, plan, registry)?;
      }
      if let Some(s) = local_types.get_mut(&key) {
        s.pop();
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      scan_expr_for_codecs(owner, cond, local_types, plan, registry)?;
      scan_expr_for_codecs(owner, then_branch, local_types, plan, registry)?;
      scan_expr_for_codecs(owner, else_branch, local_types, plan, registry)?;
    }
    PerceusExprKind::Do(xs)
    | PerceusExprKind::Recur(xs)
    | PerceusExprKind::ListLiteral { elements: xs, .. }
    | PerceusExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        scan_expr_for_codecs(owner, x, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        scan_expr_for_codecs(owner, k, local_types, plan, registry)?;
        scan_expr_for_codecs(owner, v, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        scan_expr_for_codecs(owner, v, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::StructFieldGet { target, .. } => {
      scan_expr_for_codecs(owner, target, local_types, plan, registry)?;
    }
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      scan_expr_for_codecs(owner, target, local_types, plan, registry)?;
      for u in updates {
        scan_expr_for_codecs(owner, &u.value, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          scan_expr_for_codecs(owner, &u.value, local_types, plan, registry)?;
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          scan_expr_for_codecs(owner, v, local_types, plan, registry)?;
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for p in payloads {
          scan_expr_for_codecs(owner, p, local_types, plan, registry)?;
        }
      }
    },
    PerceusExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        scan_expr_for_codecs(owner, p, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::Match { scrutinee, enum_def, arms } => {
      let scrut_eff = resolve_effective_expr_type(scrutinee, local_types);
      scan_expr_for_codecs(owner, scrutinee, local_types, plan, registry)?;
      for arm in arms {
        let mut bound = Vec::new();
        if let calcit_core::perceus_rc::PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } = &arm.pattern
        {
          for (j, b) in bindings.iter().enumerate() {
            let b_ty = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_eff.as_ref(), tag, *variant_index, j)
              .unwrap_or_else(|| b.ty.clone());
            let key = b.local();
            local_types.entry(key.clone()).or_default().push(b_ty);
            bound.push(key);
          }
        }
        scan_expr_for_codecs(owner, &arm.body, local_types, plan, registry)?;
        for key in bound {
          if let Some(s) = local_types.get_mut(&key) {
            s.pop();
          }
        }
      }
    }
    PerceusExprKind::Lambda { captures, func } => {
      let mut inner = LocalEffTypeMap::new();
      for p in &func.params {
        inner.entry(p.local()).or_default().push(p.ty.clone());
      }
      for c in captures {
        let ce = local_types
          .get(&c.local())
          .and_then(|s| s.last().cloned())
          .unwrap_or_else(|| c.ty.clone());
        inner.entry(c.local()).or_default().push(ce);
      }
      for b in &func.body {
        scan_expr_for_codecs(owner, b, &mut inner, plan, registry)?;
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      scan_expr_for_codecs(owner, callee, local_types, plan, registry)?;
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::AnyBox { value, .. } => {
      scan_expr_for_codecs(owner, value, local_types, plan, registry)?;
    }
    PerceusExprKind::DynBox { value, trait_def } => {
      let t_name = trait_def.name.ref_str().trim_start_matches(':');
      if matches!(t_name, "Debug" | "ToString") {
        let v_eff = resolve_effective_expr_type(value, local_types);
        if is_numeric_str_format_target(v_eff.as_ref()) {
          plan.uses_number_format = true;
        }
        if is_compound_str_format_target(v_eff.as_ref()) {
          let _ = register_edn_formatter_for_type(owner, &v_eff, plan, registry, 0);
        }
      }
      scan_expr_for_codecs(owner, value, local_types, plan, registry)?;
    }
    PerceusExprKind::AnyDowncast { boxed, .. } => {
      scan_expr_for_codecs(owner, boxed, local_types, plan, registry)?;
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == "calcit.core" {
        scan_core_codec_op(owner, &expr.ty, callee_def.as_ref(), args, local_types, plan, registry)?;
        // Also detect first-class `calcit.core/<codec>` passed into `map`!
        if callee_def.as_ref() == "map"
          && let (Some(recv), Some(cb)) = (args.first(), args.get(1))
        {
          scan_combinator_core_callback(owner, recv, cb, local_types, plan, registry)?;
        }
      } else if callee_ns.as_ref() == "calcit.internal" && callee_def.as_ref() == "&core-debug-value" {
        scan_core_codec_op(owner, &expr.ty, "&str", args, local_types, plan, registry)?;
      }
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::CallProc { proc, args } => {
      match proc {
        CalcitProc::JsonStringify | CalcitProc::JsonPretty => {
          if let Some(a0) = args.first() {
            let a_eff = resolve_effective_expr_type(a0, local_types);
            register_json_serializer_for_type(owner, &a_eff, matches!(proc, CalcitProc::JsonPretty), plan, registry, 0)?;
          }
        }
        CalcitProc::FormatCirruEdn => {
          if let Some(a0) = args.first() {
            let a_eff = resolve_effective_expr_type(a0, local_types);
            register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0)?;
          }
        }
        CalcitProc::Raise => {
          for a in args {
            let a_eff = resolve_effective_expr_type(a, local_types);
            if is_numeric_str_format_target(a_eff.as_ref()) {
              plan.uses_number_format = true;
            }
          }
        }
        CalcitProc::NativeNumberFormat => {
          plan.uses_number_format = true;
        }
        CalcitProc::ParseFloat => {
          plan.uses_number_parse = true;
        }
        CalcitProc::ParseCirruList | CalcitProc::NativeTryParseCirruList => {
          plan.uses_cirru_list_parse = true;
        }
        CalcitProc::ParseCirru | CalcitProc::NativeTryParseCirru => {
          plan.uses_cirru_quote_parse = true;
        }
        CalcitProc::NativeCirruQuoteToList => {
          plan.uses_cirru_quote_to_list = true;
        }
        CalcitProc::TurnTag => {
          plan.uses_turn_tag = true;
        }
        CalcitProc::NativeCompare => {
          if let Some(a0) = args.first() {
            let a_eff = resolve_effective_expr_type(a0, local_types);
            if matches!(a_eff.as_ref(), CalcitTypeAnnotation::Tag) {
              plan.uses_tag_compare = true;
            }
          }
        }
        CalcitProc::FormatCirru | CalcitProc::FormatCirruOneLiner => {
          plan.uses_cirru_emit = true;
        }
        CalcitProc::FormatToLisp | CalcitProc::PrStr => {
          if let Some(a0) = args.first() {
            let a_eff = resolve_effective_expr_type(a0, local_types);
            register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0)?;
          }
        }
        CalcitProc::NativeStr | CalcitProc::TurnString | CalcitProc::NativeStrConcat => {
          for a in args {
            let a_eff = resolve_effective_expr_type(a, local_types);
            if is_numeric_str_format_target(a_eff.as_ref()) {
              plan.uses_number_format = true;
            }
            if is_compound_str_format_target(a_eff.as_ref()) {
              let _ = register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0);
            }
          }
        }
        _ => {}
      }
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      match clean {
        "to-json" => {
          register_json_serializer_for_type(owner, &recv_eff, false, plan, registry, 0)?;
        }
        "to-json-pretty" => {
          register_json_serializer_for_type(owner, &recv_eff, true, plan, registry, 0)?;
        }
        "to-edn" => {
          register_edn_formatter_for_type(owner, &recv_eff, plan, registry, 0)?;
        }
        "parse-cirru-list" if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) => {
          plan.uses_cirru_list_parse = true;
        }
        "parse-cirru" if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) => {
          plan.uses_cirru_quote_parse = true;
        }
        "to-list" if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::CirruQuote) => {
          plan.uses_cirru_quote_to_list = true;
        }
        "compare" if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Tag) => {
          plan.uses_tag_compare = true;
        }
        "to-string" | "format" if is_numeric_str_format_target(recv_eff.as_ref()) => {
          plan.uses_number_format = true;
        }
        "parse-float" => {
          plan.uses_number_parse = true;
        }
        "join-str" | "join-string" => {
          if extract_list_elem_type(recv_eff.as_ref()).is_some_and(|et| is_numeric_str_format_target(et.as_ref())) {
            plan.uses_number_format = true;
          }
        }
        "map" | "and-then" => {
          if let Some(cb) = args.first() {
            scan_combinator_core_callback(owner, receiver, cb, local_types, plan, registry)?;
          }
        }
        _ => {}
      }
      scan_expr_for_codecs(owner, receiver, local_types, plan, registry)?;
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref,
      method,
      receiver,
      args,
      ..
    } => {
      let clean = method.ref_str().trim_start_matches('.').trim_start_matches(':');
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      match clean {
        "to-json" => {
          register_json_serializer_for_type(owner, &recv_eff, false, plan, registry, 0)?;
        }
        "to-json-pretty" => {
          register_json_serializer_for_type(owner, &recv_eff, true, plan, registry, 0)?;
        }
        "to-edn" => {
          register_edn_formatter_for_type(owner, &recv_eff, plan, registry, 0)?;
        }
        "parse-cirru-list" if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) => {
          plan.uses_cirru_list_parse = true;
        }
        "parse-cirru" if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) => {
          plan.uses_cirru_quote_parse = true;
        }
        "to-list" if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::CirruQuote) => {
          plan.uses_cirru_quote_to_list = true;
        }
        "compare" if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::Tag) => {
          plan.uses_tag_compare = true;
        }
        "to-string" | "format" if is_numeric_str_format_target(recv_eff.as_ref()) => {
          plan.uses_number_format = true;
        }
        "parse-float" => {
          plan.uses_number_parse = true;
        }
        "join-str" | "join-string"
          if extract_list_elem_type(recv_eff.as_ref()).is_some_and(|et| is_numeric_str_format_target(et.as_ref())) =>
        {
          plan.uses_number_format = true;
        }
        _ => {}
      }
      scan_expr_for_codecs(owner, trait_ref, local_types, plan, registry)?;
      scan_expr_for_codecs(owner, receiver, local_types, plan, registry)?;
      for a in args {
        scan_expr_for_codecs(owner, a, local_types, plan, registry)?;
      }
    }
    PerceusExprKind::ResetRef { target, value } => {
      scan_expr_for_codecs(owner, target, local_types, plan, registry)?;
      scan_expr_for_codecs(owner, value, local_types, plan, registry)?;
    }
    _ => {}
  }
  Ok(())
}

fn scan_combinator_core_callback(
  owner: &str,
  recv: &PerceusExpr,
  cb: &PerceusExpr,
  local_types: &mut LocalEffTypeMap,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  let PerceusExprKind::GlobalRef { ns, def, .. } = &cb.kind else {
    return Ok(());
  };
  if ns.as_ref() != "calcit.core" {
    return Ok(());
  }
  let recv_eff = resolve_effective_expr_type(recv, local_types);
  let payload_ty = extract_applied_type_args(recv_eff.as_ref())
    .into_iter()
    .next()
    .or_else(|| cb.ty.resolve_to_fn().and_then(|s| s.arg_types.first().cloned()));
  if let Some(pty) = payload_ty {
    match def.as_ref() {
      "format-cirru-edn" | "edn:format" => {
        register_edn_formatter_for_type(owner, &pty, plan, registry, 0)?;
      }
      "json:stringify" | "json-stringify" => {
        register_json_serializer_for_type(owner, &pty, false, plan, registry, 0)?;
      }
      "json:pretty" | "json-pretty" => {
        register_json_serializer_for_type(owner, &pty, true, plan, registry, 0)?;
      }
      "json:parse" | "&try-parse-json-value" => {
        plan.uses_json_parse = true;
      }
      "edn:parse" | "&edn:parse-pure" => {
        plan.uses_edn_value_parse = true;
      }
      "format-cirru" | "format-cirru-one-liner" => {
        plan.uses_cirru_emit = true;
      }
      _ => {}
    }
  }
  Ok(())
}

fn static_value_kind_label(ty: &CalcitTypeAnnotation) -> std::borrow::Cow<'static, str> {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return static_value_kind_label(expanded.as_ref());
  }
  match ty {
    CalcitTypeAnnotation::Nil => "nil".into(),
    CalcitTypeAnnotation::Unit => "&unit".into(),
    CalcitTypeAnnotation::Bool => "bool".into(),
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => "number".into(),
    CalcitTypeAnnotation::String => "string".into(),
    CalcitTypeAnnotation::Symbol => "symbol".into(),
    CalcitTypeAnnotation::Tag => "tag".into(),
    CalcitTypeAnnotation::Buffer => "buffer".into(),
    CalcitTypeAnnotation::CirruQuote => "cirru-quote".into(),
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => "list".into(),
    CalcitTypeAnnotation::Map(_, _) => "map".into(),
    CalcitTypeAnnotation::Set(_) => "set".into(),
    CalcitTypeAnnotation::Ref(_, _) => "ref".into(),
    CalcitTypeAnnotation::Struct(_, _) => "struct".into(),
    CalcitTypeAnnotation::Enum(_, _) => "enum".into(),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => "fn".into(),
    other => other.to_string().into(),
  }
}

pub(super) fn static_check_typed_value_against_shape(
  input_ty: &CalcitTypeAnnotation,
  graph: &ShapeGraph,
  node_idx: usize,
  path: &str,
) -> Result<(), String> {
  static_check_typed_value_against_shape_at_depth(input_ty, graph, node_idx, path, 0)
}

fn static_check_typed_value_against_shape_at_depth(
  input_ty: &CalcitTypeAnnotation,
  graph: &ShapeGraph,
  node_idx: usize,
  path: &str,
  depth: usize,
) -> Result<(), String> {
  if depth > 48 {
    return Ok(());
  }
  if let Some(expanded) = unwrap_schema_alias(input_ty) {
    return static_check_typed_value_against_shape_at_depth(expanded.as_ref(), graph, node_idx, path, depth);
  }
  if matches!(input_ty, CalcitTypeAnnotation::Never) {
    return Ok(());
  }
  let got = static_value_kind_label(input_ty);
  match &graph.nodes[node_idx] {
    ShapeNode::Ref(inner) => {
      if let CalcitTypeAnnotation::Ref(inner_ty, _) = input_ty {
        static_check_typed_value_against_shape_at_depth(inner_ty.as_ref(), graph, *inner, &format!("{path}.value"), depth + 1)
      } else {
        Err(format!("decode-map-as failed at {path}: expected ref, got {got}"))
      }
    }
    ShapeNode::Dynamic => Ok(()),
    ShapeNode::Nil => {
      if matches!(input_ty, CalcitTypeAnnotation::Nil) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected nil, got {got}"))
      }
    }
    ShapeNode::Unit => {
      if matches!(input_ty, CalcitTypeAnnotation::Unit) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected &unit, got {got}"))
      }
    }
    ShapeNode::Bool => {
      if matches!(input_ty, CalcitTypeAnnotation::Bool) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected bool, got {got}"))
      }
    }
    ShapeNode::Number => {
      if matches!(input_ty, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected number, got {got}"))
      }
    }
    ShapeNode::Numeric(kind) => {
      if matches!(input_ty, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
        Ok(())
      } else {
        Err(format!(
          "decode-map-as failed at {path}: expected {}, got {got}",
          kind.canonical_name()
        ))
      }
    }
    ShapeNode::String => {
      if matches!(input_ty, CalcitTypeAnnotation::String) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected string, got {got}"))
      }
    }
    ShapeNode::Tag => {
      if matches!(input_ty, CalcitTypeAnnotation::Tag) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected tag, got {got}"))
      }
    }
    ShapeNode::Symbol => {
      if matches!(input_ty, CalcitTypeAnnotation::Symbol) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected symbol, got {got}"))
      }
    }
    ShapeNode::Buffer => {
      if matches!(input_ty, CalcitTypeAnnotation::Buffer) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected buffer, got {got}"))
      }
    }
    ShapeNode::CirruQuote => {
      if matches!(input_ty, CalcitTypeAnnotation::CirruQuote) {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected cirru-quote, got {got}"))
      }
    }
    ShapeNode::Set(elem_node) => {
      if let Some(elem_ty) = extract_set_elem_type(input_ty) {
        static_check_typed_value_against_shape_at_depth(elem_ty.as_ref(), graph, *elem_node, &format!("{path}.item"), depth + 1)
      } else {
        Err(format!("decode-map-as failed at {path}: expected set, got {got}"))
      }
    }
    ShapeNode::Map { key, value } => {
      if let Some((kt, vt)) = extract_map_kv_types(input_ty) {
        static_check_typed_value_against_shape_at_depth(kt.as_ref(), graph, *key, &format!("{path}.key"), depth + 1)?;
        static_check_typed_value_against_shape_at_depth(vt.as_ref(), graph, *value, &format!("{path}.value"), depth + 1)
      } else {
        Err(format!("decode-map-as failed at {path}: expected map, got {got}"))
      }
    }
    ShapeNode::Struct { id, name, fields, .. } => {
      let short_name = name.rsplit_once('/').map(|(_, s)| s).unwrap_or(name.as_str());
      let id_short = id.rsplit_once('/').map(|(_, s)| s).unwrap_or(id.as_str());
      let is_core_target = id.is_empty() || id.starts_with("calcit.core/");
      let matched = match input_ty {
        CalcitTypeAnnotation::Struct(s, applied) => {
          let base_ok = s.definition_ref.as_deref() == Some(id.as_str())
            || (id.is_empty() && s.name.ref_str() == short_name)
            || (s.definition_ref.is_none() && (s.name.ref_str() == short_name || s.name.ref_str() == id_short));
          if base_ok && !s.generics.is_empty() && s.generics.len() == applied.len() {
            let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
              s.generics.iter().cloned().zip(applied.iter().cloned()).collect();
            for (fi, ftag) in s.fields.iter().enumerate() {
              if let Some(fty) = s.field_types.get(fi)
                && let Some((_, fnode)) = fields.iter().find(|(n, _)| n == ftag.ref_str())
              {
                let sub = fty.substitute_type_vars(&bindings);
                static_check_typed_value_against_shape_at_depth(
                  sub.as_ref(),
                  graph,
                  *fnode,
                  &format!("{path}.{}", ftag.ref_str()),
                  depth + 1,
                )?;
              }
            }
          }
          base_ok
        }
        CalcitTypeAnnotation::TypeRef(r, _) => {
          let stripped = r.trim_start_matches('\'');
          stripped == id.as_str() || stripped == name.as_str() || (is_core_target && (stripped == short_name || stripped == id_short))
        }
        _ => false,
      };
      if matched {
        Ok(())
      } else {
        Err(format!(
          "decode-map-as failed at {path}: expected map for struct :{short_name}, got {got}"
        ))
      }
    }
    ShapeNode::Enum { id, name, variants } => {
      let short_name = name.rsplit_once('/').map(|(_, s)| s).unwrap_or(name.as_str());
      let id_short = id.rsplit_once('/').map(|(_, s)| s).unwrap_or(id.as_str());
      let is_core_target = id.is_empty() || id.starts_with("calcit.core/");
      let matched = (is_core_target && (is_nominal_named(input_ty, short_name) || is_nominal_named(input_ty, id_short)))
        || matches!(input_ty, CalcitTypeAnnotation::TypeRef(r, _) if r.trim_start_matches('\'') == id.as_str() || r.trim_start_matches('\'') == name.as_str())
        || matches!(
          input_ty,
          CalcitTypeAnnotation::Enum(e, _)
            if e.definition_ref().map(|r| r.as_ref()) == Some(id.as_str())
              || (id.is_empty() && e.name().ref_str() == short_name)
              || (e.definition_ref().is_none() && (e.name().ref_str() == short_name || e.name().ref_str() == id_short))
        );
      if matched {
        if let CalcitTypeAnnotation::Enum(e, applied) = input_ty
          && !e.generics().is_empty()
          && e.generics().len() == applied.len()
        {
          let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> =
            e.generics().iter().cloned().zip(applied.iter().cloned()).collect();
          for ev in e.variants() {
            if let Some((vname, pnodes)) = variants.iter().find(|(vn, _)| vn == ev.tag.ref_str()) {
              for (pi, (pty, &pnode)) in ev.payload_types.iter().zip(pnodes.iter()).enumerate() {
                let sub = pty.substitute_type_vars(&bindings);
                static_check_typed_value_against_shape_at_depth(
                  sub.as_ref(),
                  graph,
                  pnode,
                  &format!("{path}:{vname}[{pi}]"),
                  depth + 1,
                )?;
              }
            }
          }
        }
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected enum :{name}, got {got}"))
      }
    }
    ShapeNode::MapOption { inner, .. } => {
      if matches!(input_ty, CalcitTypeAnnotation::Nil) {
        Ok(())
      } else if input_ty.is_option_type() {
        if let Some(opt_arg) = extract_applied_type_args(input_ty).into_iter().next() {
          static_check_typed_value_against_shape_at_depth(opt_arg.as_ref(), graph, *inner, path, depth + 1)
        } else {
          Ok(())
        }
      } else if let CalcitTypeAnnotation::Nullable(opt_arg) = input_ty {
        static_check_typed_value_against_shape_at_depth(opt_arg.as_ref(), graph, *inner, path, depth + 1)
      } else {
        static_check_typed_value_against_shape_at_depth(input_ty, graph, *inner, path, depth + 1)
      }
    }
    ShapeNode::List(elem_node) => {
      if let Some(elem_ty) = extract_list_elem_type(input_ty) {
        static_check_typed_value_against_shape_at_depth(elem_ty.as_ref(), graph, *elem_node, &format!("{path}[0]"), depth + 1)
      } else if let CalcitTypeAnnotation::Tuple(slots) = input_ty {
        for (idx, slot_ty) in slots.iter().enumerate() {
          static_check_typed_value_against_shape_at_depth(slot_ty.as_ref(), graph, *elem_node, &format!("{path}[{idx}]"), depth + 1)?;
        }
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected list, got {got}"))
      }
    }
    ShapeNode::Tuple(expected_slots) => {
      if let CalcitTypeAnnotation::Tuple(actual_slots) = input_ty {
        if actual_slots.len() != expected_slots.len() {
          return Err(format!(
            "decode-map-as failed at {path}: expected tuple of length {}, got {}",
            expected_slots.len(),
            actual_slots.len()
          ));
        }
        for (idx, (a, e)) in actual_slots.iter().zip(expected_slots.iter()).enumerate() {
          static_check_typed_value_against_shape_at_depth(a.as_ref(), graph, *e, &format!("{path}[{idx}]"), depth + 1)?;
        }
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected tuple, got {got}"))
      }
    }
    ShapeNode::Union { name, members, .. } => {
      let short_name = name.rsplit_once('/').map(|(_, s)| s).unwrap_or(name.as_str());
      if is_nominal_named(input_ty, short_name)
        || matches!(input_ty, CalcitTypeAnnotation::TypeRef(r, _) if r.trim_start_matches('\'') == name.as_str())
        || matches!(input_ty, CalcitTypeAnnotation::Union(u) if u.definition_ref().map(|r| r.as_ref()) == Some(name.as_str()) || u.name.ref_str() == short_name)
      {
        return Ok(());
      }
      if let Some(in_union) = input_ty.resolve_to_union()
        && let Ok(in_members) = in_union.checked_members()
      {
        for in_m in in_members {
          if !members.iter().any(|&m_idx| {
            static_check_typed_value_against_shape_at_depth(in_m.annotation.as_ref(), graph, m_idx, path, depth + 1).is_ok()
          }) {
            return Err(format!(
              "decode-map-as failed at {path}: expected {name}, got {}",
              static_value_kind_label(in_m.annotation.as_ref())
            ));
          }
        }
        return Ok(());
      }
      if members
        .iter()
        .any(|&m_idx| static_check_typed_value_against_shape_at_depth(input_ty, graph, m_idx, path, depth + 1).is_ok())
      {
        Ok(())
      } else {
        Err(format!("decode-map-as failed at {path}: expected {name}, got {got}"))
      }
    }
  }
}

fn scan_core_codec_op(
  owner: &str,
  expr_ty: &Arc<CalcitTypeAnnotation>,
  name: &str,
  args: &[PerceusExpr],
  local_types: &mut LocalEffTypeMap,
  plan: &mut CodecModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  match name {
    "json:stringify" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        register_json_serializer_for_type(owner, &a_eff, false, plan, registry, 0)?;
      }
    }
    "json:pretty" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        register_json_serializer_for_type(owner, &a_eff, true, plan, registry, 0)?;
      }
    }
    "edn:format" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0)?;
      }
    }
    "str" | "str-spaced" | "println" | "eprintln" | "echo" | "&str" | "to-string" | "turn-string" | "assert=" | "assert!=" => {
      for a in args {
        let a_eff = resolve_effective_expr_type(a, local_types);
        if is_numeric_str_format_target(a_eff.as_ref()) {
          plan.uses_number_format = true;
        }
        if is_compound_str_format_target(a_eff.as_ref()) {
          let _ = register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0);
        }
      }
    }
    "&apply-proc" => {
      if args.len() >= 2 && matches!(&args[0].kind, PerceusExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "raise") {
        for a in &args[1..args.len() - 1] {
          let a_eff = resolve_effective_expr_type(a, local_types);
          if is_numeric_str_format_target(a_eff.as_ref()) {
            plan.uses_number_format = true;
          }
        }
        let tail_eff = resolve_effective_expr_type(&args[args.len() - 1], local_types);
        if extract_list_elem_type(tail_eff.as_ref()).is_some_and(|et| is_numeric_str_format_target(et.as_ref())) {
          plan.uses_number_format = true;
        }
      }
    }
    "&number:format" | "format-number" => {
      plan.uses_number_format = true;
    }
    "join-str" | "join-string" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        if extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| is_numeric_str_format_target(et.as_ref())) {
          plan.uses_number_format = true;
        }
      }
    }
    "json:parse" | "&try-parse-json-value" => {
      plan.uses_json_parse = true;
    }
    "edn:parse" => {
      plan.uses_edn_value_parse = true;
    }
    "parse-cirru-list" | "try-parse-cirru-list" => {
      plan.uses_cirru_list_parse = true;
    }
    "parse-cirru" | "try-parse-cirru" => {
      plan.uses_cirru_quote_parse = true;
    }
    "cirru-quote:to-list" => {
      plan.uses_cirru_quote_to_list = true;
    }
    "format-cirru" | "format-cirru-one-liner" => {
      plan.uses_cirru_emit = true;
    }
    "format-to-lisp" | "to-lispy-string" => {
      if let Some(a0) = args.first() {
        let a_eff = resolve_effective_expr_type(a0, local_types);
        register_edn_formatter_for_type(owner, &a_eff, plan, registry, 0)?;
      }
    }
    "try-parse-cirru-edn-as" | "parse-cirru-edn-as" => {
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        return Err(PerceusCodegenError::new(
          owner,
          format!("`{name}` requires a static DataShape descriptor literal"),
        ));
      };
      register_edn_shape_decoder(owner, shape_json.as_ref(), plan, registry)?;
    }
    "try-parse-json-as" => {
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        return Err(PerceusCodegenError::new(
          owner,
          "`try-parse-json-as` requires a static DataShape descriptor literal",
        ));
      };
      let graph = parse_shape_graph_json(shape_json.as_ref()).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
      if graph.nodes.iter().any(|n| matches!(n, ShapeNode::Union { .. })) {
        return Err(PerceusCodegenError::new(
          owner,
          "E_WASM_TARGET: `try-parse-json-as` does not yet support Union types in WASM",
        ));
      }
      plan.uses_json_parse = true;
      let jv_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(Vec::new()));
      register_map_shape_decoder_graph(owner, &jv_ty, shape_json.as_ref(), graph, true, plan, registry)?;
    }
    "format-cirru-edn-as" => {
      let Some(input_arg) = args.first() else {
        return Err(PerceusCodegenError::new(owner, "`format-cirru-edn-as` requires a value argument"));
      };
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        return Err(PerceusCodegenError::new(
          owner,
          "`format-cirru-edn-as` requires a static DataShape descriptor literal",
        ));
      };
      let graph = parse_shape_graph_json(shape_json.as_ref()).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
      if graph
        .nodes
        .iter()
        .any(|n| matches!(n, ShapeNode::CirruQuote | ShapeNode::Unit | ShapeNode::Dynamic))
      {
        return Err(PerceusCodegenError::new(
          owner,
          "E_WASM_TARGET: `format-cirru-edn-as` does not support CirruQuote, Unit, or Dynamic shapes in WASM",
        ));
      }
      let val_eff = resolve_effective_expr_type(input_arg, local_types);
      register_edn_formatter_for_type_with_mode(owner, &val_eff, true, plan, registry, 0)?;
    }
    "format-json-as" => {
      let Some(input_arg) = args.first() else {
        return Err(PerceusCodegenError::new(owner, "`format-json-as` requires a value argument"));
      };
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        return Err(PerceusCodegenError::new(
          owner,
          "`format-json-as` requires a static DataShape descriptor literal",
        ));
      };
      let graph = parse_shape_graph_json(shape_json.as_ref()).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
      if graph.nodes.iter().any(|n| matches!(n, ShapeNode::Union { .. })) {
        return Err(PerceusCodegenError::new(
          owner,
          "E_WASM_TARGET: `format-json-as` does not yet support Union types in WASM",
        ));
      }
      let val_eff = resolve_effective_expr_type(input_arg, local_types);
      register_json_serializer_for_type(owner, &val_eff, false, plan, registry, 0)?;
    }
    "try-decode-map-as" | "decode-map-as" => {
      let Some(input_arg) = args.first() else {
        return Err(PerceusCodegenError::new(owner, format!("`{name}` requires an input argument")));
      };
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        if name == "decode-map-as" {
          return Ok(());
        }
        return Err(PerceusCodegenError::new(
          owner,
          format!("`{name}` requires a static DataShape descriptor literal"),
        ));
      };
      let in_eff = resolve_effective_expr_type(input_arg, local_types);
      if name == "decode-map-as" && matches!(in_eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) {
        return Ok(());
      }
      if classify_map_decode_input(owner, in_eff.as_ref()).is_err() {
        let graph = parse_shape_graph_json(shape_json.as_ref()).map_err(|msg| PerceusCodegenError::new(owner, msg))?;
        let target_ty = if name == "decode-map-as" {
          Some(expr_ty.clone())
        } else {
          registry.register_enum_spec(None, expr_ty.as_ref(), None);
          extract_applied_type_args(expr_ty.as_ref()).into_iter().next()
        };
        if let Some(ok_t) = target_ty {
          registry.collect_type(ok_t.as_ref());
          if ok_t.is_option_type() {
            registry.register_enum_spec(None, ok_t.as_ref(), None);
          }
          if let Some(out_elem) = extract_list_elem_type(ok_t.as_ref())
            && out_elem.is_option_type()
          {
            registry.uses_heap_list = true;
            registry.register_enum_spec(None, out_elem.as_ref(), None);
          }
          if ok_t.resolve_to_union().is_some() && in_eff.resolve_to_union().is_none() && classify_ownership(in_eff.as_ref()).is_scalar()
          {
            registry.register_union_scalar_any_box(in_eff.as_ref());
          }
        }
        if name == "try-decode-map-as" {
          if let ShapeNode::Numeric(kind) = &graph.nodes[graph.root] {
            let msg = format!("decode-map-as failed at $: number does not fit {}", kind.tag_name());
            registry.intern_string(msg.as_bytes());
          }
          if let Err(msg) = static_check_typed_value_against_shape(in_eff.as_ref(), &graph, graph.root, "$") {
            registry.intern_string(msg.as_bytes());
          }
        }
        return Ok(());
      }
      register_map_shape_decoder(owner, in_eff.as_ref(), shape_json.as_ref(), plan, registry)?;
    }
    "encode-map-as" => {
      let Some(PerceusExprKind::Literal(TypedLiteral::Str(shape_json))) = args.get(1).map(|a| &a.kind) else {
        return Err(PerceusCodegenError::new(
          owner,
          "`encode-map-as` requires a static DataShape descriptor literal",
        ));
      };
      register_map_shape_encoder(owner, expr_ty, shape_json.as_ref(), plan, registry)?;
    }
    _ => {}
  }
  Ok(())
}
