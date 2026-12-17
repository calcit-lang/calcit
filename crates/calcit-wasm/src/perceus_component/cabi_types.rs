//! Canonical ABI type representation, memory layout, flat signatures, and nominal resolution.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use calcit_core::calcit::{CalcitEnumDef, CalcitNumericRefinement, CalcitStructDef, CalcitTypeAnnotation};
use cirru_edn::EdnTag;
use wasm_encoder::ValType;

use crate::perceus_codegen::{
  EnumLayout, PerceusCodegenError, StructLayout, TypeRegistry, extract_applied_type_args, unwrap_schema_alias,
};

use super::{CABI_MAX_FLAT_RESULTS, align_to};

// ---------------------------------------------------------------------------
// Canonical ABI Type Representation
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[allow(dead_code)]
pub(crate) enum CabiType {
  Unit,
  Bool,
  Char,
  Number,
  Numeric(CalcitNumericRefinement),
  String,
  Buffer,
  List(Box<CabiType>),
  Tuple(Vec<CabiType>),
  Option(Box<CabiType>),
  Result(Box<CabiType>, Box<CabiType>),
  Struct {
    base_key: String,
    desc_id: i32,
    wit_fields: Vec<(EdnTag, CabiType)>,
  },
  Enum {
    base_key: String,
    desc_id: i32,
    wit_variants: Vec<(EdnTag, Vec<CabiType>)>,
  },
  Resource {
    base_key: String,
    desc_id: i32,
    interface: String,
    resource: String,
    owned: bool,
  },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CabiMemoryLayout {
  pub(super) size: i32,
  pub(super) alignment: i32,
}

pub(super) fn cabi_enum_discrim_size(variant_count: usize) -> i32 {
  if variant_count <= 256 {
    1
  } else if variant_count <= 65_536 {
    2
  } else {
    4
  }
}

pub(super) fn cabi_fields_layout<'a>(fields: impl Iterator<Item = &'a CabiType>) -> (CabiMemoryLayout, Vec<i32>) {
  let mut size = 0i32;
  let mut alignment = 1i32;
  let mut offsets = Vec::new();
  for field_ty in fields {
    let fl = cabi_memory_layout(field_ty);
    size = align_to(size, fl.alignment);
    offsets.push(size);
    size += fl.size;
    alignment = alignment.max(fl.alignment);
  }
  (
    CabiMemoryLayout {
      size: align_to(size, alignment),
      alignment,
    },
    offsets,
  )
}

pub(super) fn cabi_variant_cases_layout(cases: &[Vec<CabiType>]) -> (CabiMemoryLayout, i32, Vec<(CabiMemoryLayout, Vec<i32>)>) {
  let payloads: Vec<(CabiMemoryLayout, Vec<i32>)> = cases.iter().map(|p| cabi_fields_layout(p.iter())).collect();
  let discrim_size = cabi_enum_discrim_size(cases.len());
  let payload_align = payloads.iter().map(|(l, _)| l.alignment).max().unwrap_or(1);
  let alignment = discrim_size.max(payload_align);
  let payload_offset = align_to(discrim_size, payload_align);
  let payload_size = payloads.iter().map(|(l, _)| l.size).max().unwrap_or(0);
  (
    CabiMemoryLayout {
      size: align_to(payload_offset + payload_size, alignment),
      alignment,
    },
    payload_offset,
    payloads,
  )
}

pub(super) fn cabi_memory_layout(ty: &CabiType) -> CabiMemoryLayout {
  match ty {
    CabiType::Unit => CabiMemoryLayout { size: 0, alignment: 1 },
    CabiType::Bool => CabiMemoryLayout { size: 1, alignment: 1 },
    CabiType::Char => CabiMemoryLayout { size: 4, alignment: 4 },
    CabiType::Number => CabiMemoryLayout { size: 8, alignment: 8 },
    CabiType::Numeric(kind) => match kind {
      CalcitNumericRefinement::Int8 | CalcitNumericRefinement::UInt8 => CabiMemoryLayout { size: 1, alignment: 1 },
      CalcitNumericRefinement::Int16 | CalcitNumericRefinement::UInt16 => CabiMemoryLayout { size: 2, alignment: 2 },
      CalcitNumericRefinement::Int32
      | CalcitNumericRefinement::UInt32
      | CalcitNumericRefinement::Float32
      | CalcitNumericRefinement::Char => CabiMemoryLayout { size: 4, alignment: 4 },
      CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 | CalcitNumericRefinement::Float64 => {
        CabiMemoryLayout { size: 8, alignment: 8 }
      }
    },
    CabiType::String | CabiType::Buffer | CabiType::List(_) => CabiMemoryLayout { size: 8, alignment: 4 },
    CabiType::Tuple(items) => cabi_fields_layout(items.iter()).0,
    CabiType::Option(inner) => cabi_variant_cases_layout(&[vec![], vec![(**inner).clone()]]).0,
    CabiType::Result(ok, err) => cabi_variant_cases_layout(&[vec![(**ok).clone()], vec![(**err).clone()]]).0,
    CabiType::Struct { wit_fields, .. } => cabi_fields_layout(wit_fields.iter().map(|(_, t)| t)).0,
    CabiType::Enum { wit_variants, .. } => {
      let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
      cabi_variant_cases_layout(&cases).0
    }
    CabiType::Resource { .. } => CabiMemoryLayout { size: 4, alignment: 4 },
  }
}

pub(super) fn cabi_owns_memory(ty: &CabiType) -> bool {
  match ty {
    CabiType::String | CabiType::Buffer | CabiType::List(_) => true,
    CabiType::Tuple(items) => items.iter().any(cabi_owns_memory),
    CabiType::Option(inner) => cabi_owns_memory(inner),
    CabiType::Result(ok, err) => cabi_owns_memory(ok) || cabi_owns_memory(err),
    CabiType::Struct { wit_fields, .. } => wit_fields.iter().any(|(_, t)| cabi_owns_memory(t)),
    CabiType::Enum { wit_variants, .. } => wit_variants.iter().any(|(_, p)| p.iter().any(cabi_owns_memory)),
    CabiType::Unit | CabiType::Bool | CabiType::Char | CabiType::Number | CabiType::Numeric(_) | CabiType::Resource { .. } => false,
  }
}

pub(super) fn cabi_contains_resource(ty: &CabiType) -> bool {
  match ty {
    CabiType::Resource { .. } => true,
    CabiType::List(inner) | CabiType::Option(inner) => cabi_contains_resource(inner),
    CabiType::Tuple(items) => items.iter().any(cabi_contains_resource),
    CabiType::Result(ok, err) => cabi_contains_resource(ok) || cabi_contains_resource(err),
    CabiType::Struct { wit_fields, .. } => wit_fields.iter().any(|(_, t)| cabi_contains_resource(t)),
    CabiType::Enum { wit_variants, .. } => wit_variants.iter().any(|(_, p)| p.iter().any(cabi_contains_resource)),
    CabiType::Unit
    | CabiType::Bool
    | CabiType::Char
    | CabiType::Number
    | CabiType::Numeric(_)
    | CabiType::String
    | CabiType::Buffer => false,
  }
}

pub(super) fn collect_cabi_resources(ty: &CabiType, out: &mut BTreeMap<i32, (String, String)>) {
  match ty {
    CabiType::Resource {
      desc_id,
      interface,
      resource,
      ..
    } => {
      out.entry(*desc_id).or_insert_with(|| (interface.clone(), resource.clone()));
    }
    CabiType::List(inner) | CabiType::Option(inner) => collect_cabi_resources(inner, out),
    CabiType::Tuple(items) => {
      for item in items {
        collect_cabi_resources(item, out);
      }
    }
    CabiType::Result(ok, err) => {
      collect_cabi_resources(ok, out);
      collect_cabi_resources(err, out);
    }
    CabiType::Struct { wit_fields, .. } => {
      for (_, field_ty) in wit_fields {
        collect_cabi_resources(field_ty, out);
      }
    }
    CabiType::Enum { wit_variants, .. } => {
      for (_, payloads) in wit_variants {
        for payload in payloads {
          collect_cabi_resources(payload, out);
        }
      }
    }
    CabiType::Unit
    | CabiType::Bool
    | CabiType::Char
    | CabiType::Number
    | CabiType::Numeric(_)
    | CabiType::String
    | CabiType::Buffer => {}
  }
}

fn join_flat_type(a: ValType, b: ValType) -> ValType {
  if a == b {
    return a;
  }
  match (a, b) {
    (ValType::I32, ValType::F32) | (ValType::F32, ValType::I32) => ValType::I32,
    _ => ValType::I64,
  }
}

pub(super) fn join_variant_flat_cases(cases: &[Vec<ValType>]) -> Vec<ValType> {
  let max_payload = cases.iter().map(Vec::len).max().unwrap_or(0);
  let mut out = Vec::with_capacity(1 + max_payload);
  out.push(ValType::I32);
  for i in 0..max_payload {
    let mut joined: Option<ValType> = None;
    for c in cases {
      if let Some(&vt) = c.get(i) {
        joined = Some(match joined {
          Some(prev) => join_flat_type(prev, vt),
          None => vt,
        });
      }
    }
    if let Some(vt) = joined {
      out.push(vt);
    }
  }
  out
}

fn cabi_numeric_flat_type(kind: CalcitNumericRefinement) -> ValType {
  match kind {
    CalcitNumericRefinement::Int8
    | CalcitNumericRefinement::UInt8
    | CalcitNumericRefinement::Int16
    | CalcitNumericRefinement::UInt16
    | CalcitNumericRefinement::Int32
    | CalcitNumericRefinement::UInt32
    | CalcitNumericRefinement::Char => ValType::I32,
    CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => ValType::I64,
    CalcitNumericRefinement::Float32 => ValType::F32,
    CalcitNumericRefinement::Float64 => ValType::F64,
  }
}

pub(super) fn cabi_flat_types(ty: &CabiType) -> Vec<ValType> {
  match ty {
    CabiType::Unit => vec![],
    CabiType::Bool | CabiType::Char | CabiType::Resource { .. } => vec![ValType::I32],
    CabiType::Number => vec![ValType::F64],
    CabiType::Numeric(kind) => vec![cabi_numeric_flat_type(*kind)],
    CabiType::String | CabiType::Buffer | CabiType::List(_) => vec![ValType::I32, ValType::I32],
    CabiType::Tuple(items) => items.iter().flat_map(cabi_flat_types).collect(),
    CabiType::Option(inner) => join_variant_flat_cases(&[vec![], cabi_flat_types(inner)]),
    CabiType::Result(ok, err) => join_variant_flat_cases(&[cabi_flat_types(ok), cabi_flat_types(err)]),
    CabiType::Struct { wit_fields, .. } => wit_fields.iter().flat_map(|(_, t)| cabi_flat_types(t)).collect(),
    CabiType::Enum { wit_variants, .. } => {
      let cases: Vec<Vec<ValType>> = wit_variants
        .iter()
        .map(|(_, p)| p.iter().flat_map(cabi_flat_types).collect())
        .collect();
      join_variant_flat_cases(&cases)
    }
  }
}

pub(super) fn ensure_struct_layout(
  registry: &mut TypeRegistry,
  struct_def: Option<&Arc<CalcitStructDef>>,
  ty: &CalcitTypeAnnotation,
) -> Option<StructLayout> {
  let _ = registry.register_struct_spec(struct_def, ty, None)?;
  registry.lookup_struct_spec(struct_def, ty, None).cloned()
}

pub(super) fn ensure_enum_layout(
  registry: &mut TypeRegistry,
  enum_def: Option<&Arc<CalcitEnumDef>>,
  ty: &CalcitTypeAnnotation,
) -> Option<EnumLayout> {
  let _ = registry.register_enum_spec(enum_def, ty, None)?;
  registry.lookup_enum_spec(enum_def, ty, None).cloned()
}

type SubstStructFields = (String, Vec<(EdnTag, Arc<CalcitTypeAnnotation>)>);
type SubstEnumVariants = (String, Vec<(EdnTag, Vec<Arc<CalcitTypeAnnotation>>)>);

pub(super) fn subst_struct_fields(
  registry: &TypeRegistry,
  struct_def: Option<&Arc<CalcitStructDef>>,
  ty: &CalcitTypeAnnotation,
) -> Option<SubstStructFields> {
  let tmpl = registry.resolve_struct_template(struct_def, ty)?;
  let applied = extract_applied_type_args(ty);
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
    bindings.insert(g.clone(), arg.clone());
  }
  let fields = tmpl
    .fields
    .into_iter()
    .map(|f| {
      let inst = if bindings.is_empty() {
        f.ty
      } else {
        f.ty.substitute_type_vars(&bindings)
      };
      (f.tag, inst)
    })
    .collect();
  Some((tmpl.base_key, fields))
}

pub(super) fn subst_enum_variants(
  registry: &TypeRegistry,
  enum_def: Option<&Arc<CalcitEnumDef>>,
  ty: &CalcitTypeAnnotation,
) -> Option<SubstEnumVariants> {
  let tmpl = registry.resolve_enum_template(enum_def, ty)?;
  let applied = extract_applied_type_args(ty);
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
    bindings.insert(g.clone(), arg.clone());
  }
  let variants = tmpl
    .variants
    .into_iter()
    .map(|v| {
      let payloads = v
        .payload_types
        .into_iter()
        .map(|pt| {
          if bindings.is_empty() {
            pt
          } else {
            pt.substitute_type_vars(&bindings)
          }
        })
        .collect();
      (v.tag, payloads)
    })
    .collect();
  Some((tmpl.base_key, variants))
}

pub(super) fn struct_field_byte_offset(layout: &StructLayout, field_name: &str) -> u64 {
  let idx = layout
    .fields
    .iter()
    .position(|f| f.tag.ref_str() == field_name)
    .expect("struct field exists");
  8 + (idx as u64) * 8
}

fn lookup_wasm_resource_binding(
  owner: &str,
  base_key: &str,
) -> Result<Option<calcit_core::snapshot::WasmResourceBinding>, PerceusCodegenError> {
  let Some((ns, def_name)) = base_key.split_once('/') else {
    return Ok(None);
  };
  let Some(ffi) = calcit_core::program::lookup_def_ffi(ns, def_name) else {
    return Ok(None);
  };
  calcit_core::snapshot::parse_wasm_resource_binding(&ffi, base_key)
    .map_err(|e| PerceusCodegenError::new(owner, format!("E_COMPONENT_IR_CONTRACT: {e}")))
}

pub(super) fn resolve_cabi_type_with_ownership(
  owner: &str,
  ty: &Arc<CalcitTypeAnnotation>,
  registry: &mut TypeRegistry,
  resource_owned: bool,
) -> Result<(CabiType, Arc<CalcitTypeAnnotation>), PerceusCodegenError> {
  resolve_cabi_type_at_depth(owner, ty, registry, resource_owned, 0)
}

fn resolve_cabi_type_at_depth(
  owner: &str,
  ty: &Arc<CalcitTypeAnnotation>,
  registry: &mut TypeRegistry,
  resource_owned: bool,
  depth: usize,
) -> Result<(CabiType, Arc<CalcitTypeAnnotation>), PerceusCodegenError> {
  if depth >= 48 {
    return Err(PerceusCodegenError::new(
      owner,
      "recursive or deeply nested type is not representable in the Canonical ABI adapter",
    ));
  }
  let clean = unwrap_schema_alias(ty.as_ref()).unwrap_or_else(|| ty.clone());
  match clean.as_ref() {
    CalcitTypeAnnotation::Unit => Ok((CabiType::Unit, clean)),
    CalcitTypeAnnotation::Bool => Ok((CabiType::Bool, clean)),
    CalcitTypeAnnotation::Number => Ok((CabiType::Number, clean)),
    CalcitTypeAnnotation::Numeric(CalcitNumericRefinement::Char) => Ok((CabiType::Char, clean)),
    CalcitTypeAnnotation::Numeric(kind) => Ok((CabiType::Numeric(*kind), clean)),
    CalcitTypeAnnotation::String => Ok((CabiType::String, clean)),
    CalcitTypeAnnotation::Buffer => Ok((CabiType::Buffer, clean)),
    CalcitTypeAnnotation::List(elem) => {
      let (inner_cabi, _) = resolve_cabi_type_at_depth(owner, elem, registry, resource_owned, depth + 1)?;
      Ok((CabiType::List(Box::new(inner_cabi)), clean))
    }
    CalcitTypeAnnotation::Tuple(items) => {
      registry.collect_type(clean.as_ref());
      let _ = ensure_struct_layout(registry, None, clean.as_ref());
      let mut wit_items = Vec::with_capacity(items.len());
      for item in items.iter() {
        let (ic, _) = resolve_cabi_type_at_depth(owner, item, registry, resource_owned, depth + 1)?;
        wit_items.push(ic);
      }
      Ok((CabiType::Tuple(wit_items), clean))
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      resolve_cabi_enum_from_def(owner, &clean, Some(enum_def), args.as_slice(), registry, resource_owned, depth)
    }
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      resolve_cabi_struct_from_def(owner, &clean, Some(struct_def), args.as_slice(), registry, resource_owned, depth)
    }
    CalcitTypeAnnotation::TypeRef(raw_name, args) => {
      let stripped = raw_name.trim_start_matches('\'');
      if matches!(stripped, "Option" | "calcit.core/Option") && args.len() == 1 {
        let _ = ensure_enum_layout(registry, None, clean.as_ref());
        let (inner, _) = resolve_cabi_type_at_depth(owner, &args[0], registry, resource_owned, depth + 1)?;
        return Ok((CabiType::Option(Box::new(inner)), clean));
      }
      if matches!(stripped, "Result" | "calcit.core/Result") && args.len() == 2 {
        let _ = ensure_enum_layout(registry, None, clean.as_ref());
        let (ok_c, _) = resolve_cabi_type_at_depth(owner, &args[0], registry, resource_owned, depth + 1)?;
        let (err_c, _) = resolve_cabi_type_at_depth(owner, &args[1], registry, resource_owned, depth + 1)?;
        return Ok((CabiType::Result(Box::new(ok_c), Box::new(err_c)), clean));
      }
      if ensure_struct_layout(registry, None, clean.as_ref()).is_some() {
        return resolve_cabi_struct_from_def(owner, &clean, None, args.as_slice(), registry, resource_owned, depth);
      }
      if ensure_enum_layout(registry, None, clean.as_ref()).is_some() {
        return resolve_cabi_enum_from_def(owner, &clean, None, args.as_slice(), registry, resource_owned, depth);
      }
      Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_COMPONENT_IR_CONTRACT: `{owner}` uses unsupported Canonical ABI nominal type `{}`",
          clean.to_brief_string()
        ),
      ))
    }
    _ => Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_IR_CONTRACT: `{owner}` uses `{}`, which is not representable on the Component Model Canonical ABI boundary",
        clean.to_brief_string()
      ),
    )),
  }
}

fn resolve_cabi_struct_from_def(
  owner: &str,
  clean: &Arc<CalcitTypeAnnotation>,
  def_opt: Option<&Arc<CalcitStructDef>>,
  args: &[Arc<CalcitTypeAnnotation>],
  registry: &mut TypeRegistry,
  resource_owned: bool,
  depth: usize,
) -> Result<(CabiType, Arc<CalcitTypeAnnotation>), PerceusCodegenError> {
  let layout = ensure_struct_layout(registry, def_opt, clean.as_ref()).ok_or_else(|| {
    PerceusCodegenError::new(
      owner,
      format!(
        "missing Perceus StructLayout for Canonical ABI record `{}`",
        clean.to_brief_string()
      ),
    )
  })?;
  let (base_key, field_tys) = subst_struct_fields(registry, def_opt, clean.as_ref()).ok_or_else(|| {
    PerceusCodegenError::new(
      owner,
      format!(
        "missing Perceus StructTemplate for Canonical ABI record `{}`",
        clean.to_brief_string()
      ),
    )
  })?;
  if let Some(binding) = lookup_wasm_resource_binding(owner, &base_key)? {
    if !layout.fields.is_empty() || !args.is_empty() {
      return Err(PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_IR_CONTRACT: WIT resource struct `{base_key}` must declare zero fields and zero generic parameters"),
      ));
    }
    return Ok((
      CabiType::Resource {
        base_key,
        desc_id: layout.desc_id,
        interface: binding.interface,
        resource: binding.resource,
        owned: resource_owned,
      },
      clean.clone(),
    ));
  }
  let resolved_def = def_opt
    .map(|d| d.as_ref().clone())
    .or_else(|| registry.named_structs.get(&base_key).map(|d| d.as_ref().clone()))
    .or_else(|| clean.resolve_to_struct());
  let decl_order: Vec<EdnTag> = if let Some(def) = &resolved_def {
    def.declaration_fields().to_vec()
  } else {
    layout.fields.iter().map(|f| f.tag.clone()).collect()
  };
  let mut wit_fields = Vec::with_capacity(decl_order.len());
  for f_tag in decl_order {
    let (_, f_ty) = field_tys.iter().find(|(t, _)| *t == f_tag).ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("missing field `:{}` in Perceus StructLayout `{base_key}`", f_tag.ref_str()),
      )
    })?;
    let (fc, _) = resolve_cabi_type_at_depth(owner, f_ty, registry, resource_owned, depth + 1)?;
    wit_fields.push((f_tag, fc));
  }
  Ok((
    CabiType::Struct {
      base_key,
      desc_id: layout.desc_id,
      wit_fields,
    },
    clean.clone(),
  ))
}

fn resolve_cabi_enum_from_def(
  owner: &str,
  clean: &Arc<CalcitTypeAnnotation>,
  def_opt: Option<&Arc<CalcitEnumDef>>,
  args: &[Arc<CalcitTypeAnnotation>],
  registry: &mut TypeRegistry,
  resource_owned: bool,
  depth: usize,
) -> Result<(CabiType, Arc<CalcitTypeAnnotation>), PerceusCodegenError> {
  let layout = ensure_enum_layout(registry, def_opt, clean.as_ref()).ok_or_else(|| {
    PerceusCodegenError::new(
      owner,
      format!("missing Perceus EnumLayout for Canonical ABI variant `{}`", clean.to_brief_string()),
    )
  })?;
  let (base_key, variant_tys) = subst_enum_variants(registry, def_opt, clean.as_ref()).ok_or_else(|| {
    PerceusCodegenError::new(
      owner,
      format!(
        "missing Perceus EnumTemplate for Canonical ABI variant `{}`",
        clean.to_brief_string()
      ),
    )
  })?;
  if base_key == "calcit.core/Option" && args.len() == 1 {
    let (inner, _) = resolve_cabi_type_at_depth(owner, &args[0], registry, resource_owned, depth + 1)?;
    return Ok((CabiType::Option(Box::new(inner)), clean.clone()));
  }
  if base_key == "calcit.core/Result" && args.len() == 2 {
    let (ok_c, _) = resolve_cabi_type_at_depth(owner, &args[0], registry, resource_owned, depth + 1)?;
    let (err_c, _) = resolve_cabi_type_at_depth(owner, &args[1], registry, resource_owned, depth + 1)?;
    return Ok((CabiType::Result(Box::new(ok_c), Box::new(err_c)), clean.clone()));
  }
  let nominal_def = def_opt
    .map(|d| d.as_ref().clone())
    .or_else(|| registry.named_enums.get(&base_key).map(|d| d.as_ref().clone()))
    .or_else(|| clean.resolve_to_enum());
  let decl_tags: Vec<EdnTag> = if let Some(def) = &nominal_def {
    def.variants_in_declaration_order().into_iter().map(|v| v.tag.clone()).collect()
  } else {
    layout.variants.iter().map(|v| v.tag.clone()).collect()
  };
  let mut wit_variants = Vec::with_capacity(decl_tags.len());
  for v_tag in decl_tags {
    let (_, payload_types) = variant_tys.iter().find(|(t, _)| *t == v_tag).ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("missing variant `:{}` in Perceus EnumLayout `{base_key}`", v_tag.ref_str()),
      )
    })?;
    let mut payloads = Vec::with_capacity(payload_types.len());
    for pt in payload_types {
      let (pc, _) = resolve_cabi_type_at_depth(owner, pt, registry, resource_owned, depth + 1)?;
      payloads.push(pc);
    }
    wit_variants.push((v_tag, payloads));
  }
  Ok((
    CabiType::Enum {
      base_key,
      desc_id: layout.desc_id,
      wit_variants,
    },
    clean.clone(),
  ))
}

#[derive(Clone, Debug)]
pub(super) struct CabiStreamConsumer {
  pub(super) max_total_bytes: u32,
  pub(super) max_chunk_bytes: u32,
  pub(super) handler_ns: String,
  pub(super) handler_def: String,
  pub(super) total_limit_variant: u32,
  pub(super) stream_read_idx: u32,
  pub(super) stream_cancel_read_idx: u32,
  pub(super) stream_drop_readable_idx: u32,
  pub(super) step_func_idx: u32,
  pub(super) callback_func_idx: u32,
  pub(super) callback_symbol: String,
}

#[derive(Clone, Debug)]
pub(crate) struct CabiExportAdapter {
  pub(crate) owner: String,
  pub(super) target_ns: String,
  pub(super) target_def: String,
  pub(crate) interface: Option<String>,
  pub(crate) raw_symbol: String,
  pub(super) emitted_symbol: String,
  pub(super) post_return_symbol: Option<String>,
  pub(crate) is_async: bool,
  pub(super) task_return_import_idx: Option<u32>,
  pub(super) stream_consumer: Option<CabiStreamConsumer>,
  pub(crate) param_names: Vec<String>,
  pub(crate) params: Vec<(CabiType, Arc<CalcitTypeAnnotation>)>,
  pub(crate) result: (CabiType, Arc<CalcitTypeAnnotation>),
  pub(super) adapter_func_idx: u32,
  pub(super) post_return_func_idx: Option<u32>,
}

impl CabiExportAdapter {
  pub(crate) fn is_streaming(&self) -> bool {
    self.stream_consumer.is_some()
  }

  #[cfg(test)]
  pub(crate) fn new_for_test(
    owner: String,
    interface: Option<String>,
    raw_symbol: String,
    param_names: Vec<String>,
    params: Vec<(CabiType, Arc<CalcitTypeAnnotation>)>,
    result: (CabiType, Arc<CalcitTypeAnnotation>),
  ) -> Self {
    let emitted_symbol = interface
      .as_deref()
      .map_or_else(|| raw_symbol.clone(), |i| format!("{i}#{raw_symbol}"));
    Self {
      owner,
      target_ns: "app.main".to_owned(),
      target_def: raw_symbol.clone(),
      interface,
      raw_symbol,
      emitted_symbol,
      post_return_symbol: None,
      is_async: false,
      task_return_import_idx: None,
      stream_consumer: None,
      param_names,
      params,
      result,
      adapter_func_idx: 0,
      post_return_func_idx: None,
    }
  }
}

#[derive(Clone, Debug)]
pub(crate) struct CabiImportAdapter {
  pub(crate) module: String,
  pub(crate) symbol: String,
  pub(crate) is_async: bool,
  pub(crate) param_names: Vec<String>,
  pub(crate) params: Vec<(CabiType, Arc<CalcitTypeAnnotation>)>,
  pub(crate) result: (CabiType, Arc<CalcitTypeAnnotation>),
  pub(crate) host_import_idx: u32,
}

pub(super) fn format_export_symbol(interface: Option<&str>, symbol: &str) -> String {
  if let Some(iface) = interface {
    format!("{iface}#{symbol}")
  } else {
    symbol.to_owned()
  }
}

pub(super) fn cabi_export_needs_post_return(res: &CabiType) -> bool {
  if matches!(res, CabiType::Unit) {
    return false;
  }
  if cabi_owns_memory(res) {
    return true;
  }
  cabi_flat_types(res).len() > CABI_MAX_FLAT_RESULTS
}

pub(super) fn collect_cabi_drop_types(ty: &CabiType, out: &mut Vec<CabiType>, seen: &mut HashSet<CabiType>) {
  match ty {
    CabiType::List(inner) | CabiType::Option(inner) => collect_cabi_drop_types(inner, out, seen),
    CabiType::Tuple(items) => {
      for item in items {
        collect_cabi_drop_types(item, out, seen);
      }
    }
    CabiType::Result(ok, err) => {
      collect_cabi_drop_types(ok, out, seen);
      collect_cabi_drop_types(err, out, seen);
    }
    CabiType::Struct { wit_fields, .. } => {
      for (_, ft) in wit_fields {
        collect_cabi_drop_types(ft, out, seen);
      }
    }
    CabiType::Enum { wit_variants, .. } => {
      for (_, payloads) in wit_variants {
        for pt in payloads {
          collect_cabi_drop_types(pt, out, seen);
        }
      }
    }
    _ => {}
  }
  if cabi_owns_memory(ty) && seen.insert(ty.clone()) {
    out.push(ty.clone());
  }
}
