//! Perceus `cabi_realloc` + Canonical ABI codecs + WASI 0.3.1 `wasi:cli/command`
//! and `wasi:http/proxy@0.2.12` Component emission & packaging.
//!
//! All Canonical ABI allocations (`cabi_realloc`) and deallocations (`$cabi_free`)
//! route directly through Perceus `FN_ALLOC` / `FN_FREE`, sharing a single
//! `$live_allocs` ledger and recycling through both small (`< 1024` bytes) and
//! large (`>= 1024` bytes) free lists with zero memory or handle leaks.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use calcit_core::calcit::{CalcitEnumDef, CalcitNumericRefinement, CalcitProc, CalcitStructDef, CalcitTypeAnnotation};
use calcit_core::perceus_rc::{PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusProgram};
use calcit_core::typed_ir::TypedExportKind;
use cirru_edn::EdnTag;
use wasm_encoder::{
  BlockType, CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection, Ieee32, Ieee64, ImportSection, Instruction,
  MemArg, TypeSection, ValType,
};

use crate::perceus_codegen::{
  CompileEnv, DESC_BUFFER, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_STRING, EnumLayout, FN_ALLOC, FN_FREE, FN_LIST_PREPARE_APPEND,
  FN_RC_DROP, FN_RC_DUP, FN_STR_FROM_RODATA, FREE_LIST_MAX_BYTES, HEAP_BASE, LARGE_BLOCK_SIZE_TAG, LocalEffTypeMap, MIN_ALLOC_BYTES,
  PerceusCodegenError, PerceusWasmCtx, PerceusWasmOptions, StructLayout, TypeRegistry, UserFnInfo, classify_ownership,
  compute_header_size_tag, effective_ownership, extract_applied_type_args, extract_list_elem_type, intern_wasm_sig, mem_f64, mem_i32,
  mem_u8, resolve_effective_expr_type, unwrap_schema_alias, wasm_val_type,
};
use crate::{WasiWorld, WasmBoundary};

const WASI_GUEST_PATH_LIMIT: i32 = 4096;
const WASI_PREOPEN_FD_LIMIT: i32 = 64;
const WASI_PREOPEN_NAME_LIMIT: i32 = 4096;
const WASI_TEXT_FILE_LIMIT: i32 = 4 * 1024 * 1024;
const MAX_HTTP_BODY_BYTES: i32 = 4 * 1024 * 1024;
const HTTP_RETPTR_BYTES: i32 = 64;
const HTTP_READ_CHUNK_BYTES: i64 = 64 * 1024;
const HTTP_WRITE_CHUNK_BYTES: i32 = 4096;
const CABI_MAX_FLAT_PARAMS: usize = 16;
const CABI_MAX_FLAT_RESULTS: usize = 1;

const HTTP_STATIC_CONTENT_TYPE_KEY: &[u8] = b"content-type";
const HTTP_STATIC_CONTENT_TYPE_TEXT_PLAIN: &[u8] = b"text/plain; charset=utf-8";
const HTTP_STATIC_BAD_REQUEST_MSG: &[u8] = b"invalid HTTP request";
const HTTP_STATIC_BODY_TOO_LARGE_MSG: &[u8] = b"HTTP request body exceeds 4 MiB limit";
const HTTP_STATIC_INTERNAL_ERROR_MSG: &[u8] = b"handler failed";

const READ_STDIN_ERR_MSG: &[u8] = b"read-stdin-text failed: host read error, invalid UTF-8, or input exceeds 4 MiB";
const FS_READ_ERR_MSG: &[u8] = b"FsPath .read-text failed: host read error, invalid UTF-8, denied path, or file exceeds 4 MiB";
const FS_READ_BYTES_ERR_MSG: &[u8] = b"FsPath .read-bytes failed: host read error, denied path, or file exceeds 4 MiB";
const FS_WRITE_ERR_MSG: &[u8] = b"FsPath .write-text! failed: host write error, denied path, or payload exceeds 4 MiB";

fn mem_i16(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 1,
    memory_index: 0,
  }
}

fn mem_i64(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 3,
    memory_index: 0,
  }
}

fn mem_f32(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 2,
    memory_index: 0,
  }
}

fn align_to(offset: i32, alignment: i32) -> i32 {
  debug_assert!(alignment > 0 && (alignment & (alignment - 1)) == 0);
  (offset + (alignment - 1)) & !(alignment - 1)
}

#[derive(Clone, Debug)]
struct HostImportSpec {
  module: String,
  name: String,
  params: Vec<ValType>,
  results: Vec<ValType>,
}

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
struct CabiMemoryLayout {
  size: i32,
  alignment: i32,
}

fn cabi_enum_discrim_size(variant_count: usize) -> i32 {
  if variant_count <= 256 {
    1
  } else if variant_count <= 65_536 {
    2
  } else {
    4
  }
}

fn cabi_fields_layout<'a>(fields: impl Iterator<Item = &'a CabiType>) -> (CabiMemoryLayout, Vec<i32>) {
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

fn cabi_variant_cases_layout(cases: &[Vec<CabiType>]) -> (CabiMemoryLayout, i32, Vec<(CabiMemoryLayout, Vec<i32>)>) {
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

fn cabi_memory_layout(ty: &CabiType) -> CabiMemoryLayout {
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

fn cabi_owns_memory(ty: &CabiType) -> bool {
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

fn cabi_contains_resource(ty: &CabiType) -> bool {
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

fn collect_cabi_resources(ty: &CabiType, out: &mut BTreeMap<i32, (String, String)>) {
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

fn join_variant_flat_cases(cases: &[Vec<ValType>]) -> Vec<ValType> {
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

fn cabi_flat_types(ty: &CabiType) -> Vec<ValType> {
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

fn ensure_struct_layout(
  registry: &mut TypeRegistry,
  struct_def: Option<&Arc<CalcitStructDef>>,
  ty: &CalcitTypeAnnotation,
) -> Option<StructLayout> {
  let _ = registry.register_struct_spec(struct_def, ty, None)?;
  registry.lookup_struct_spec(struct_def, ty, None).cloned()
}

fn ensure_enum_layout(
  registry: &mut TypeRegistry,
  enum_def: Option<&Arc<CalcitEnumDef>>,
  ty: &CalcitTypeAnnotation,
) -> Option<EnumLayout> {
  let _ = registry.register_enum_spec(enum_def, ty, None)?;
  registry.lookup_enum_spec(enum_def, ty, None).cloned()
}

type SubstStructFields = (String, Vec<(EdnTag, Arc<CalcitTypeAnnotation>)>);
type SubstEnumVariants = (String, Vec<(EdnTag, Vec<Arc<CalcitTypeAnnotation>>)>);

fn subst_struct_fields(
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

fn subst_enum_variants(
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

fn struct_field_byte_offset(layout: &StructLayout, field_name: &str) -> u64 {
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
    .map_err(|e| PerceusCodegenError::new(owner, format!("E_WASM_RESOURCE_METADATA: {e}")))
}

fn resolve_cabi_type_with_ownership(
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
    CalcitTypeAnnotation::StructValue(struct_def) => {
      resolve_cabi_struct_from_def(owner, &clean, Some(struct_def), &[], registry, resource_owned, depth)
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
          "E_COMPONENT_ABI_UNSUPPORTED_TYPE: `{owner}` uses unsupported Canonical ABI nominal type `{}`",
          clean.to_brief_string()
        ),
      ))
    }
    _ => Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_ABI_UNSUPPORTED_TYPE: `{owner}` uses `{}`, which is not representable on the Component Model Canonical ABI boundary",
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
        format!("E_WASM_RESOURCE_FIELDS: WIT resource struct `{base_key}` must declare zero fields and zero generic parameters"),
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
struct CabiStreamConsumer {
  max_total_bytes: u32,
  max_chunk_bytes: u32,
  handler_ns: String,
  handler_def: String,
  total_limit_variant: u32,
  stream_read_idx: u32,
  stream_cancel_read_idx: u32,
  stream_drop_readable_idx: u32,
  step_func_idx: u32,
  callback_func_idx: u32,
  callback_symbol: String,
}

#[derive(Clone, Debug)]
struct CabiExportAdapter {
  owner: String,
  target_ns: String,
  target_def: String,
  interface: Option<String>,
  raw_symbol: String,
  emitted_symbol: String,
  post_return_symbol: Option<String>,
  is_async: bool,
  task_return_import_idx: Option<u32>,
  stream_consumer: Option<CabiStreamConsumer>,
  params: Vec<(CabiType, Arc<CalcitTypeAnnotation>)>,
  result: (CabiType, Arc<CalcitTypeAnnotation>),
  adapter_func_idx: u32,
  post_return_func_idx: Option<u32>,
}

#[derive(Clone, Debug)]
struct CabiImportAdapter {
  module: String,
  symbol: String,
  is_async: bool,
  params: Vec<(CabiType, Arc<CalcitTypeAnnotation>)>,
  result: (CabiType, Arc<CalcitTypeAnnotation>),
  host_import_idx: u32,
}

fn format_export_symbol(interface: Option<&str>, symbol: &str) -> String {
  if let Some(iface) = interface {
    format!("{iface}#{symbol}")
  } else {
    symbol.to_owned()
  }
}

fn cabi_export_needs_post_return(res: &CabiType) -> bool {
  if matches!(res, CabiType::Unit) {
    return false;
  }
  if cabi_owns_memory(res) {
    return true;
  }
  cabi_flat_types(res).len() > CABI_MAX_FLAT_RESULTS
}

// ---------------------------------------------------------------------------
// Component Module Plan & Usage Analysis
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct ComponentModulePlan {
  pub(crate) uses_preview1_quit: bool,
  pub(crate) uses_preview1_clock: bool,
  pub(crate) uses_preview1_random: bool,
  pub(crate) uses_preview1_poll: bool,
  pub(crate) uses_preview1_args: bool,
  pub(crate) uses_preview1_env: bool,
  pub(crate) uses_preview1_fs_read: bool,
  pub(crate) uses_preview1_fs_write: bool,
  pub(crate) uses_preview1_fs_read_dir: bool,
  pub(crate) preview1_clock_idx: Option<u32>,
  pub(crate) preview1_random_idx: Option<u32>,
  pub(crate) preview1_poll_idx: Option<u32>,
  pub(crate) preview1_args_sizes_idx: Option<u32>,
  pub(crate) preview1_args_get_idx: Option<u32>,
  pub(crate) preview1_environ_sizes_idx: Option<u32>,
  pub(crate) preview1_environ_get_idx: Option<u32>,
  pub(crate) preview1_prestat_get_idx: Option<u32>,
  pub(crate) preview1_prestat_dir_name_idx: Option<u32>,
  pub(crate) preview1_path_open_idx: Option<u32>,
  pub(crate) preview1_fd_filestat_get_idx: Option<u32>,
  pub(crate) preview1_fd_read_idx: Option<u32>,
  pub(crate) preview1_fd_readdir_idx: Option<u32>,
  pub(crate) preview1_fd_close_idx: Option<u32>,
  fn_preview1_open_path: Option<u32>,
  is_component: bool,
  needs_utf8_validator: bool,
  is_wasi: bool,
  world: WasiWorld,

  uses_stdout: bool,
  uses_stderr: bool,
  uses_args: bool,
  uses_env: bool,
  uses_exit: bool,
  uses_stdin: bool,
  uses_fs_read: bool,
  uses_fs_write: bool,
  uses_fs_read_dir: bool,
  uses_wait: bool,
  uses_monotonic_clock: bool,
  uses_wall_clock: bool,
  uses_random: bool,

  host_imports: Vec<HostImportSpec>,
  host_import_map: HashMap<(String, String), u32>,

  export_adapters: Vec<CabiExportAdapter>,
  import_adapters: HashMap<String, CabiImportAdapter>,
  cabi_drop_fns: BTreeMap<CabiType, u32>,
  /// Maps each imported WIT resource's Perceus `desc_id` to its `[resource-drop]<name>` host import index.
  pub(crate) resource_drop_hooks: Vec<(i32, u32)>,

  // Shared helper function indices
  pub(crate) fn_cabi_realloc: Option<u32>,
  pub(crate) fn_cabi_free: Option<u32>,
  pub(crate) fn_utf8_valid: Option<u32>,
  pub(crate) fn_str_from_cabi: Option<u32>,
  pub(crate) fn_buf_from_cabi: Option<u32>,

  // WASI 0.3.1 CLI / FS / Random / Wait helper function indices
  pub(crate) fn_cli_write_stdout: Option<u32>,
  pub(crate) fn_cli_write_stderr: Option<u32>,
  pub(crate) fn_cli_get_args: Option<u32>,
  pub(crate) fn_cli_get_env: Option<u32>,
  pub(crate) fn_cli_read_stdin: Option<u32>,
  pub(crate) fn_wasi_random_bytes: Option<u32>,
  pub(crate) fn_wasi_wait: Option<u32>,
  fn_fs_route_path: Option<u32>,
  fn_fs_select_preopen: Option<u32>,
  fn_fs_open_at: Option<u32>,
  fn_fs_read_raw: Option<u32>,
  pub(crate) fn_fs_read_text: Option<u32>,
  pub(crate) fn_fs_read_bytes: Option<u32>,
  pub(crate) fn_fs_write_bytes: Option<u32>,
  pub(crate) fn_fs_read_dir: Option<u32>,
  fn_wasi_cli_run: Option<(u32, u32, bool, bool)>, // (run_idx, entry_idx, entry_ret_is_heap, is_async)

  // WASI HTTP 0.2.12 helper function indices & streaming state
  fn_http_write_all: Option<u32>,
  fn_http_send_plain: Option<u32>,
  fn_http_handle: Option<(u32, u32)>, // (handle_idx, entry_idx)
  pub(crate) is_http_streaming: bool,
  pub(crate) http_stream_globals: Option<HttpStreamGlobals>,

  // Pre-registered Perceus layouts for WASI / HTTP types
  opt_string_layout: Option<EnumLayout>,
  opt_bool_layout: Option<EnumLayout>,
  res_string_string_layout: Option<EnumLayout>,
  res_buffer_string_layout: Option<EnumLayout>,
  res_unit_string_layout: Option<EnumLayout>,
  res_list_fs_path_string_layout: Option<EnumLayout>,
  res_list_string_string_layout: Option<EnumLayout>,
  fs_path_layout: Option<StructLayout>,
  http_header_layout: Option<StructLayout>,
  http_request_layout: Option<StructLayout>,
  http_response_layout: Option<StructLayout>,
  http_method_layout: Option<EnumLayout>,
  http_body_layout: Option<EnumLayout>,
  res_http_response_layout: Option<EnumLayout>,
  readable_byte_stream_layout: Option<StructLayout>,
  stream_consume_error_layout: Option<EnumLayout>,
  res_unit_stream_err_layout: Option<EnumLayout>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HttpStreamGlobals {
  pub(crate) stream_obj: u32,
  pub(crate) active: u32,
  pub(crate) in_stream: u32,
  pub(crate) in_body: u32,
}

impl ComponentModulePlan {
  pub(crate) fn is_resource_desc(&self, desc_id: i32) -> bool {
    self.resource_drop_hooks.iter().any(|(d, _)| *d == desc_id)
  }

  fn add_import(&mut self, module: &str, name: &str, params: Vec<ValType>, results: Vec<ValType>) -> u32 {
    let key = (module.to_owned(), name.to_owned());
    if let Some(&idx) = self.host_import_map.get(&key) {
      return idx;
    }
    let idx = self.host_imports.len() as u32;
    self.host_imports.push(HostImportSpec {
      module: module.to_owned(),
      name: name.to_owned(),
      params,
      results,
    });
    self.host_import_map.insert(key, idx);
    idx
  }

  fn imp(&self, module: &str, name: &str) -> u32 {
    self.host_import_map[&(module.to_owned(), name.to_owned())]
  }

  fn uses_async_wasi_cli(&self) -> bool {
    self.uses_stdout
      || self.uses_stderr
      || self.uses_stdin
      || self.uses_fs_read
      || self.uses_fs_write
      || self.uses_fs_read_dir
      || self.uses_wait
      || self.import_adapters.values().any(|a| a.is_async)
  }

  fn is_scoped_stream_export(&self, owner: &str) -> bool {
    self.export_adapters.iter().any(|a| a.owner == owner && a.stream_consumer.is_some())
  }

  pub(crate) fn assign_globals(&mut self, base_global: u32) {
    if self.is_component && self.is_wasi && self.world == WasiWorld::Http && self.is_http_streaming {
      self.http_stream_globals = Some(HttpStreamGlobals {
        stream_obj: base_global,
        active: base_global + 1,
        in_stream: base_global + 2,
        in_body: base_global + 3,
      });
    }
  }

  pub(crate) fn extra_i32_globals_count(&self) -> u32 {
    if self.http_stream_globals.is_some() { 4 } else { 0 }
  }
}

fn resolve_wasm_import_module_symbol(ns: &str, def_name: &str) -> Option<(String, String)> {
  let code = calcit_core::program::lookup_compiled_def(ns, def_name)
    .map(|d| d.preprocessed_code)
    .or_else(|| calcit_core::program::lookup_def_code(ns, def_name))?;
  let calcit_core::calcit::Calcit::List(xs) = &code else {
    return None;
  };
  let body: Vec<&calcit_core::calcit::Calcit> = xs
    .iter()
    .skip(3)
    .filter(|item| !calcit_core::builtins::syntax::is_function_metadata_hint(item))
    .collect();
  if let [calcit_core::calcit::Calcit::Str(m), calcit_core::calcit::Calcit::Str(s)] = body.as_slice() {
    Some((m.to_string(), s.to_string()))
  } else {
    None
  }
}

pub(crate) fn prepare_component_for_program(
  program: &PerceusProgram,
  options: &PerceusWasmOptions,
  registry: &mut TypeRegistry,
) -> Result<ComponentModulePlan, PerceusCodegenError> {
  if options.wasi && options.world == WasiWorld::Realtime && options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      "wasi",
      "E_WASI_WORLD: `--world realtime` requires `--boundary component`; WASI Preview 1 has no realtime component world",
    ));
  }
  if options.wasi && options.world == WasiWorld::Http && options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      "wasi",
      "`calcit wasi --world http --perceus` targets `wasi:http/proxy@0.2.12` and requires `--boundary component`",
    ));
  }

  let mut plan = ComponentModulePlan {
    is_component: options.boundary == WasmBoundary::Component,
    needs_utf8_validator: registry.uses_buffer_to_utf8,
    is_wasi: options.wasi,
    world: options.world,
    ..Default::default()
  };

  if plan.is_component && plan.is_wasi && plan.world == WasiWorld::Http {
    let (entry_ns, entry_def) = options.entry.as_ref().ok_or_else(|| {
      PerceusCodegenError::new(
        "wasi:http/incoming-handler",
        "WASI HTTP target requires an `entry` function (`(namespace, def_name)`)",
      )
    })?;
    let entry_owner = format!("{entry_ns}/{entry_def}");
    let entry_pf = program
      .modules
      .get(entry_ns.as_str())
      .and_then(|m| m.defs.get(entry_def.as_str()))
      .and_then(|d| match &d.kind {
        PerceusDefKind::Function(pf) => Some(pf),
        _ => None,
      })
      .ok_or_else(|| PerceusCodegenError::new(&entry_owner, "E_WASI_HTTP_ENTRY: HTTP handler entry function was not compiled"))?;
    plan.is_http_streaming = validate_http_entry_signature(&entry_owner, entry_pf)?;
  }

  // Scan all functions & trait methods for WASI capability usage and Component exports/imports.
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      let owner = format!("{ns}/{def_name}");
      match &def.kind {
        PerceusDefKind::Function(pf) => {
          if !plan.is_component
            && options.wasi
            && options.world == WasiWorld::Command
            && !options.emit_core
            && let TypedExportKind::WasmImport { module, .. } = &pf.export_kind
          {
            let resolved_module = if module.is_empty() {
              resolve_wasm_import_module_symbol(ns, def_name)
                .map(|(m, _)| m)
                .unwrap_or_else(|| module.clone())
            } else {
              module.clone()
            };
            return Err(PerceusCodegenError::new(
              &owner,
              format!(
                "E_WASM_CAPABILITY: `{owner}` declares custom WASM import `{resolved_module}`; `calcit wasi --world command` does not permit custom host imports without `--emit-core`"
              ),
            ));
          }
          if plan.is_component {
            match &pf.export_kind {
              TypedExportKind::WasmExport { interface, symbol } => {
                if options.wasi && options.world == WasiWorld::Command {
                  return Err(PerceusCodegenError::new(
                    &owner,
                    format!(
                      "E_WASI_COMMAND_EXPORT: `{owner}` declares a generic Component export; `calcit wasi --boundary component` only exports `wasi:cli/run@0.3.1`"
                    ),
                  ));
                }
                if options.wasi && options.world == WasiWorld::Http {
                  return Err(PerceusCodegenError::new(
                    &owner,
                    "E_WASI_HTTP_EXPORT: `calcit wasi --world http --perceus` only exports `wasi:http/incoming-handler@0.2.12`",
                  ));
                }
                let is_async = def.schema.resolve_to_fn().is_some_and(|s| s.is_async_invocation());
                if options.wasi && options.world == WasiWorld::Realtime && is_async {
                  return Err(PerceusCodegenError::new(
                    &owner,
                    format!(
                      "E_WASI_REALTIME_SIGNATURE: `{owner}` in `--world realtime` (`{}`) must be synchronous",
                      crate::realtime_server::MODULE
                    ),
                  ));
                }
                let export_own_params: Vec<usize> = match calcit_core::program::lookup_def_ffi(ns, def_name) {
                  Some(ffi) => calcit_core::snapshot::parse_wasm_export_binding(&ffi, &owner)
                    .map_err(|e| PerceusCodegenError::new(&owner, format!("E_WASM_RESOURCE_OWN_PARAM: {e}")))?
                    .map(|b| b.own_params)
                    .unwrap_or_default(),
                  None => Vec::new(),
                };
                for &idx in &export_own_params {
                  if idx >= pf.params.len() {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASM_RESOURCE_OWN_PARAM: `{owner}` `:own-params` index {idx} is out of bounds for {} parameter(s)",
                        pf.params.len()
                      ),
                    ));
                  }
                }
                let result = resolve_cabi_type_with_ownership(&owner, &pf.return_ty, registry, true)?;
                let base_symbol = format_export_symbol(interface.as_deref(), symbol);
                let stream_consumer = extract_perceus_stream_consumer(&owner, pf, is_async, &base_symbol, &result.0, program)?;
                let mut params = Vec::with_capacity(pf.params.len());
                if stream_consumer.is_none() {
                  for (idx, p) in pf.params.iter().enumerate() {
                    let is_owned_param = export_own_params.contains(&idx);
                    let resolved = resolve_cabi_type_with_ownership(&owner, &p.ty, registry, is_owned_param)?;
                    if is_owned_param && !cabi_contains_resource(&resolved.0) {
                      return Err(PerceusCodegenError::new(
                        &owner,
                        format!("E_WASM_RESOURCE_OWN_PARAM: `{owner}` `:own-params` index {idx} does not contain a WIT resource type"),
                      ));
                    }
                    params.push(resolved);
                  }
                }
                let emitted_symbol = if stream_consumer.is_some() {
                  format!("[async-lift]{base_symbol}")
                } else if is_async {
                  format!("[async-lift-stackful]{base_symbol}")
                } else {
                  base_symbol
                };
                let post_return_symbol =
                  (!is_async && cabi_export_needs_post_return(&result.0)).then(|| format!("cabi_post_{emitted_symbol}"));
                plan.export_adapters.push(CabiExportAdapter {
                  owner: owner.clone(),
                  target_ns: ns.to_string(),
                  target_def: def_name.to_string(),
                  interface: interface.clone(),
                  raw_symbol: symbol.clone(),
                  emitted_symbol,
                  post_return_symbol,
                  is_async,
                  task_return_import_idx: None,
                  stream_consumer,
                  params,
                  result,
                  adapter_func_idx: 0,
                  post_return_func_idx: None,
                });
              }
              TypedExportKind::WasmImport { module, symbol } => {
                let (resolved_module, resolved_symbol) = if module.is_empty() {
                  resolve_wasm_import_module_symbol(ns, def_name).unwrap_or_else(|| (module.clone(), symbol.clone()))
                } else {
                  (module.clone(), symbol.clone())
                };
                if options.wasi && options.world == WasiWorld::Command {
                  if !options.emit_core {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASM_CAPABILITY: `{owner}` declares custom WASM import `{resolved_module}`; `calcit wasi --world command` does not permit custom host imports without `--emit-core`"
                      ),
                    ));
                  }
                  if [
                    "wasi:cli/",
                    "[export]wasi:cli/",
                    "wasi:clocks/",
                    "wasi:filesystem/",
                    "wasi:random/",
                    "wasi:sockets/",
                  ]
                  .iter()
                  .any(|prefix| resolved_module.starts_with(prefix))
                  {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASI_COMMAND_IMPORT: `{owner}` declares reserved WASI command import `{resolved_module}`; compiler-managed WASI interfaces cannot be overridden"
                      ),
                    ));
                  }
                }
                let is_async = def.schema.resolve_to_fn().is_some_and(|s| s.is_async_invocation());
                let is_http_db = options.wasi
                  && options.world == WasiWorld::Http
                  && matches!(resolved_module.as_str(), "calcit:db/sql@0.1.0" | "calcit:db/kv@0.1.0");
                let wrap_cabi_err = |err: PerceusCodegenError| {
                  if is_http_db {
                    PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASI_HTTP_DB_IMPORT: `{owner} ({resolved_module}.{resolved_symbol})` violates the pinned `calcit:db@0.1.0` contract: {}",
                        err.message
                      ),
                    )
                  } else {
                    err
                  }
                };
                let import_own_params: Vec<usize> = match calcit_core::program::lookup_def_ffi(ns, def_name) {
                  Some(ffi) => calcit_core::snapshot::parse_wasm_import_binding(&ffi, &owner)
                    .map_err(|e| PerceusCodegenError::new(&owner, format!("E_WASM_RESOURCE_OWN_PARAM: {e}")))?
                    .map(|b| b.own_params)
                    .unwrap_or_default(),
                  None => Vec::new(),
                };
                for &idx in &import_own_params {
                  if idx >= pf.params.len() {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASM_RESOURCE_OWN_PARAM: `{owner}` `:own-params` index {idx} is out of bounds for {} parameter(s)",
                        pf.params.len()
                      ),
                    ));
                  }
                  if idx == 0 && resolved_symbol.starts_with("[method]") {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!(
                        "E_WASM_RESOURCE_OWN_PARAM: `{owner}` (`{resolved_symbol}`) cannot mark method receiver parameter 0 as `own`; WIT resource methods always borrow `self`"
                      ),
                    ));
                  }
                }
                let mut params = Vec::with_capacity(pf.params.len());
                for (idx, p) in pf.params.iter().enumerate() {
                  let is_owned_param = import_own_params.contains(&idx);
                  let resolved = resolve_cabi_type_with_ownership(&owner, &p.ty, registry, is_owned_param).map_err(wrap_cabi_err)?;
                  if is_owned_param && !cabi_contains_resource(&resolved.0) {
                    return Err(PerceusCodegenError::new(
                      &owner,
                      format!("E_WASM_RESOURCE_OWN_PARAM: `{owner}` `:own-params` index {idx} does not contain a WIT resource type"),
                    ));
                  }
                  params.push(resolved);
                }
                let result = resolve_cabi_type_with_ownership(&owner, &pf.return_ty, registry, true).map_err(wrap_cabi_err)?;
                plan.import_adapters.insert(
                  owner.clone(),
                  CabiImportAdapter {
                    module: resolved_module,
                    symbol: resolved_symbol,
                    is_async,
                    params,
                    result,
                    host_import_idx: 0,
                  },
                );
              }
              _ => {}
            }
          }
          scan_fn_wasi_usage(&owner, pf, options, &mut plan, registry)?;
        }
        PerceusDefKind::GlobalRef { init, .. } => {
          let mut local_types = LocalEffTypeMap::new();
          scan_expr_wasi_usage(&owner, init, options, &mut plan, registry, &mut local_types)?;
        }
        PerceusDefKind::Const(init) => {
          let mut local_types = LocalEffTypeMap::new();
          scan_expr_wasi_usage(&owner, init, options, &mut plan, registry, &mut local_types)?;
        }
        PerceusDefKind::ImplDef(impl_block) => {
          for (m_tag, method_expr) in &impl_block.methods {
            let m_owner = format!("{owner}#{}", m_tag.ref_str());
            let mut local_types = LocalEffTypeMap::new();
            scan_expr_wasi_usage(&m_owner, method_expr, options, &mut plan, registry, &mut local_types)?;
          }
        }
        _ => {}
      }
    }
  }

  if options.wasi && options.world == WasiWorld::Http {
    validate_perceus_http_imports(options.emit_core, &plan.import_adapters)?;
    let mut referenced = collect_referenced_program_defs(program);
    if let Some((entry_ns, entry_def)) = options.entry.as_ref() {
      referenced.insert(format!("{entry_ns}/{entry_def}"));
    }
    plan.import_adapters.retain(|owner, _| referenced.contains(owner));
  }

  if options.wasi && options.world == WasiWorld::Realtime {
    validate_perceus_realtime_component(options.emit_core, &plan.import_adapters, &plan.export_adapters)?;
  } else if plan.is_component {
    validate_component_export_symbols(&plan.export_adapters)?;
  }

  // Intern static strings & nominal layouts needed by WASI / HTTP runtime helpers.
  if plan.uses_stdout || plan.uses_stderr {
    let _ = registry.intern_string(b" ");
    let _ = registry.intern_string(b"\n");
    let _ = registry.intern_string(b"Calcit raise");
    let _ = registry.intern_string(b"<value>");
  }
  if plan.uses_stdin {
    let _ = registry.intern_string(READ_STDIN_ERR_MSG);
  }
  if plan.uses_fs_read || plan.uses_preview1_fs_read {
    let _ = registry.intern_string(FS_READ_ERR_MSG);
    let _ = registry.intern_string(FS_READ_BYTES_ERR_MSG);
  }
  if plan.uses_fs_write || plan.uses_preview1_fs_write {
    let _ = registry.intern_string(FS_WRITE_ERR_MSG);
  }
  if plan.uses_fs_read_dir || plan.uses_preview1_fs_read_dir {
    let _ = registry.intern_string(b"fs-path:read-dir failed");
    let _ = registry.intern_string(b"fs-path:walk-dir failed");
    let _ = registry.intern_string(b"try-read-dir failed");
  }
  if plan.uses_wait || plan.uses_preview1_poll {
    let _ = registry.intern_string(b"wait-ms failed");
    let _ = registry.intern_string(b"wait-ms expected an integer millisecond duration in 0..4294967295");
  }

  let str_ty = Arc::new(CalcitTypeAnnotation::String);
  let buf_ty = Arc::new(CalcitTypeAnnotation::Buffer);
  let unit_ty = Arc::new(CalcitTypeAnnotation::Unit);
  let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

  if plan.uses_env || plan.uses_preview1_env {
    let opt_str = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![str_ty.clone()]),
    ));
    plan.opt_string_layout = ensure_enum_layout(registry, None, opt_str.as_ref());
  }
  if plan.uses_stdin || plan.uses_fs_read || plan.uses_preview1_fs_read {
    let res_str = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![str_ty.clone(), str_ty.clone()]),
    ));
    plan.res_string_string_layout = ensure_enum_layout(registry, None, res_str.as_ref());
  }
  if plan.uses_stdin || plan.uses_fs_read || plan.uses_preview1_fs_read || plan.uses_random || plan.uses_preview1_random {
    let res_buf = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![buf_ty, str_ty.clone()]),
    ));
    plan.res_buffer_string_layout = ensure_enum_layout(registry, None, res_buf.as_ref());
  }
  if plan.uses_fs_write || plan.uses_preview1_fs_write || plan.uses_wait || plan.uses_preview1_poll {
    let res_unit = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![unit_ty, str_ty.clone()]),
    ));
    plan.res_unit_string_layout = ensure_enum_layout(registry, None, res_unit.as_ref());
  }
  if plan.uses_fs_read
    || plan.uses_fs_write
    || plan.uses_fs_read_dir
    || plan.uses_preview1_fs_read
    || plan.uses_preview1_fs_write
    || plan.uses_preview1_fs_read_dir
    || plan.fs_path_layout.is_some()
  {
    let fsp = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(Vec::new())));
    plan.fs_path_layout = ensure_struct_layout(registry, None, fsp.as_ref());
  }
  if plan.uses_fs_read_dir || plan.uses_preview1_fs_read_dir {
    let opt_bool = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![bool_ty]),
    ));
    plan.opt_bool_layout = ensure_enum_layout(registry, None, opt_bool.as_ref());
    let fsp = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(Vec::new())));
    let list_fsp = Arc::new(CalcitTypeAnnotation::List(fsp));
    let res_list_fsp = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![list_fsp, str_ty.clone()]),
    ));
    plan.res_list_fs_path_string_layout = ensure_enum_layout(registry, None, res_list_fsp.as_ref());
    let list_str = Arc::new(CalcitTypeAnnotation::List(str_ty.clone()));
    let res_list_str = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![list_str, str_ty.clone()]),
    ));
    plan.res_list_string_string_layout = ensure_enum_layout(registry, None, res_list_str.as_ref());
  }

  if plan.is_component && plan.is_wasi && plan.world == WasiWorld::Http {
    let _ = registry.intern_string(b"/");
    let _ = registry.intern_string(HTTP_STATIC_CONTENT_TYPE_KEY);
    let _ = registry.intern_string(HTTP_STATIC_CONTENT_TYPE_TEXT_PLAIN);
    let _ = registry.intern_string(HTTP_STATIC_BAD_REQUEST_MSG);
    let _ = registry.intern_string(HTTP_STATIC_BODY_TOO_LARGE_MSG);
    let _ = registry.intern_string(HTTP_STATIC_INTERNAL_ERROR_MSG);

    let tref = |n: &'static str| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(n), Arc::new(Vec::new())));
    plan.http_header_layout = ensure_struct_layout(registry, None, tref("calcit.core/HttpHeader").as_ref());
    plan.http_request_layout = ensure_struct_layout(registry, None, tref("calcit.core/HttpRequest").as_ref());
    plan.http_response_layout = ensure_struct_layout(registry, None, tref("calcit.core/HttpResponse").as_ref());
    plan.http_method_layout = ensure_enum_layout(registry, None, tref("calcit.core/HttpMethod").as_ref());
    plan.http_body_layout = ensure_enum_layout(registry, None, tref("calcit.core/HttpBody").as_ref());
    let res_resp = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![tref("calcit.core/HttpResponse"), str_ty]),
    ));
    plan.res_http_response_layout = ensure_enum_layout(registry, None, res_resp.as_ref());
    if plan.is_http_streaming {
      let rbs_ty = tref("calcit.core/ReadableByteStream");
      let sce_ty = tref("calcit.core/StreamConsumeError");
      plan.readable_byte_stream_layout = ensure_struct_layout(registry, None, rbs_ty.as_ref());
      plan.stream_consume_error_layout = ensure_enum_layout(registry, None, sce_ty.as_ref());
      let res_stream = Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Result"),
        Arc::new(vec![Arc::new(CalcitTypeAnnotation::Unit), sce_ty]),
      ));
      plan.res_unit_stream_err_layout = ensure_enum_layout(registry, None, res_stream.as_ref());
    }
  }

  // Plan host imports for Component boundary.
  if plan.is_component {
    if plan.is_wasi {
      match plan.world {
        WasiWorld::Command => {
          if plan.uses_stdout {
            register_wasi_03_stdio_imports(&mut plan, "stdout");
          }
          if plan.uses_stderr {
            register_wasi_03_stdio_imports(&mut plan, "stderr");
          }
          if plan.uses_args {
            plan.add_import("wasi:cli/environment@0.3.1", "get-arguments", vec![ValType::I32], vec![]);
          }
          if plan.uses_env {
            plan.add_import("wasi:cli/environment@0.3.1", "get-environment", vec![ValType::I32], vec![]);
          }
          if plan.uses_exit {
            plan.add_import("wasi:cli/exit@0.3.1", "exit-with-code", vec![ValType::I32], vec![]);
          }
          if plan.uses_monotonic_clock {
            plan.add_import("wasi:clocks/monotonic-clock@0.3.1", "now", vec![], vec![ValType::I64]);
          }
          if plan.uses_wait {
            plan.add_import(
              "wasi:clocks/monotonic-clock@0.3.1",
              "[async-lower]wait-for",
              vec![ValType::I64],
              vec![ValType::I32],
            );
          }
          if plan.uses_wall_clock {
            plan.add_import("wasi:clocks/system-clock@0.3.1", "now", vec![ValType::I32], vec![]);
          }
          if plan.uses_random {
            plan.add_import(
              "wasi:random/random@0.3.1",
              "get-random-bytes",
              vec![ValType::I64, ValType::I32],
              vec![],
            );
          }
          if plan.uses_stdin {
            let m = "wasi:cli/stdin@0.3.1";
            plan.add_import(m, "read-via-stream", vec![ValType::I32], vec![]);
            plan.add_import(
              m,
              "[async-lower][stream-read-0]read-via-stream",
              vec![ValType::I32, ValType::I32, ValType::I32],
              vec![ValType::I32],
            );
            plan.add_import(m, "[stream-drop-readable-0]read-via-stream", vec![ValType::I32], vec![]);
            plan.add_import(
              m,
              "[future-read-1]read-via-stream",
              vec![ValType::I32, ValType::I32],
              vec![ValType::I32],
            );
            plan.add_import(m, "[future-drop-readable-1]read-via-stream", vec![ValType::I32], vec![]);
          }
          if plan.uses_fs_read || plan.uses_fs_write || plan.uses_fs_read_dir {
            plan.add_import("wasi:filesystem/preopens@0.3.1", "get-directories", vec![ValType::I32], vec![]);
            let ft = "wasi:filesystem/types@0.3.1";
            plan.add_import(ft, "[resource-drop]descriptor", vec![ValType::I32], vec![]);
            plan.add_import(
              ft,
              "[async-lower][method]descriptor.open-at",
              vec![ValType::I32, ValType::I32],
              vec![ValType::I32],
            );
            if plan.uses_fs_read {
              plan.add_import(
                ft,
                "[method]descriptor.read-via-stream",
                vec![ValType::I32, ValType::I64, ValType::I32],
                vec![],
              );
              plan.add_import(
                ft,
                "[async-lower][stream-read-0][method]descriptor.read-via-stream",
                vec![ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[stream-drop-readable-0][method]descriptor.read-via-stream",
                vec![ValType::I32],
                vec![],
              );
              plan.add_import(
                ft,
                "[future-read-1][method]descriptor.read-via-stream",
                vec![ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[future-drop-readable-1][method]descriptor.read-via-stream",
                vec![ValType::I32],
                vec![],
              );
            }
            if plan.uses_fs_write {
              plan.add_import(ft, "[stream-new-0][method]descriptor.write-via-stream", vec![], vec![ValType::I64]);
              plan.add_import(
                ft,
                "[stream-write-0][method]descriptor.write-via-stream",
                vec![ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[stream-drop-writable-0][method]descriptor.write-via-stream",
                vec![ValType::I32],
                vec![],
              );
              plan.add_import(
                ft,
                "[method]descriptor.write-via-stream",
                vec![ValType::I32, ValType::I32, ValType::I64],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[future-read-1][method]descriptor.write-via-stream",
                vec![ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[future-drop-readable-1][method]descriptor.write-via-stream",
                vec![ValType::I32],
                vec![],
              );
            }
            if plan.uses_fs_read_dir {
              plan.add_import(ft, "[method]descriptor.read-directory", vec![ValType::I32, ValType::I32], vec![]);
              plan.add_import(
                ft,
                "[async-lower][stream-read-0][method]descriptor.read-directory",
                vec![ValType::I32, ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[stream-drop-readable-0][method]descriptor.read-directory",
                vec![ValType::I32],
                vec![],
              );
              plan.add_import(
                ft,
                "[future-read-1][method]descriptor.read-directory",
                vec![ValType::I32, ValType::I32],
                vec![ValType::I32],
              );
              plan.add_import(
                ft,
                "[future-drop-readable-1][method]descriptor.read-directory",
                vec![ValType::I32],
                vec![],
              );
            }
          }
          if plan.uses_async_wasi_cli() {
            plan.add_import("$root", "[waitable-set-new]", vec![], vec![ValType::I32]);
            plan.add_import("$root", "[waitable-set-wait]", vec![ValType::I32, ValType::I32], vec![ValType::I32]);
            plan.add_import("$root", "[waitable-set-drop]", vec![ValType::I32], vec![]);
            plan.add_import("$root", "[waitable-join]", vec![ValType::I32, ValType::I32], vec![]);
            plan.add_import("$root", "[subtask-drop]", vec![ValType::I32], vec![]);
            plan.add_import("[export]wasi:cli/run@0.3.1", "[task-return]run", vec![ValType::I32], vec![]);
          }
        }
        WasiWorld::Http => {
          register_wasi_http_02_imports(&mut plan);
          if plan.uses_stdout {
            plan.add_import("wasi:cli/stdout@0.2.12", "get-stdout", vec![], vec![ValType::I32]);
          }
          if plan.uses_stderr {
            plan.add_import("wasi:cli/stderr@0.2.12", "get-stderr", vec![], vec![ValType::I32]);
          }
          if plan.uses_env {
            plan.add_import("wasi:cli/environment@0.2.12", "get-environment", vec![ValType::I32], vec![]);
          }
          if plan.uses_monotonic_clock {
            plan.add_import("wasi:clocks/monotonic-clock@0.2.12", "now", vec![], vec![ValType::I64]);
          }
          if plan.uses_wall_clock {
            plan.add_import("wasi:clocks/wall-clock@0.2.12", "now", vec![ValType::I32], vec![]);
          }
          if plan.uses_random {
            plan.add_import(
              "wasi:random/random@0.2.12",
              "get-random-bytes",
              vec![ValType::I64, ValType::I32],
              vec![],
            );
          }
        }
        WasiWorld::Realtime => {}
      }
    }

    // Register Canonical ABI async lifecycle imports for async `defwasm-export` & `ReadableByteStream` consumers.
    let has_stream_export = plan.export_adapters.iter().any(|a| a.stream_consumer.is_some());
    if has_stream_export {
      plan.add_import("$root", "[waitable-set-new]", vec![], vec![ValType::I32]);
      plan.add_import("$root", "[waitable-join]", vec![ValType::I32, ValType::I32], vec![]);
      plan.add_import("$root", "[waitable-set-drop]", vec![ValType::I32], vec![]);
      plan.add_import("$root", "[context-get-0]", vec![], vec![ValType::I32]);
      plan.add_import("$root", "[context-set-0]", vec![ValType::I32], vec![]);
      plan.add_import("[export]$root", "[task-cancel]", vec![], vec![]);
    }
    for i in 0..plan.export_adapters.len() {
      let export_mod = plan.export_adapters[i]
        .interface
        .as_deref()
        .map(|iface| format!("[export]{iface}"))
        .unwrap_or_else(|| "[export]$root".to_owned());
      let raw_sym = plan.export_adapters[i].raw_symbol.clone();
      if plan.export_adapters[i].stream_consumer.is_some() {
        let tr = plan.add_import(
          &export_mod,
          &format!("[task-return]{raw_sym}"),
          vec![ValType::I32, ValType::I32],
          vec![],
        );
        let sr = plan.add_import(
          &export_mod,
          &format!("[async-lower][stream-read-0]{raw_sym}"),
          vec![ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        );
        let sc = plan.add_import(
          &export_mod,
          &format!("[async-lower][stream-cancel-read-0]{raw_sym}"),
          vec![ValType::I32],
          vec![ValType::I32],
        );
        let sd = plan.add_import(
          &export_mod,
          &format!("[stream-drop-readable-0]{raw_sym}"),
          vec![ValType::I32],
          vec![],
        );
        plan.export_adapters[i].task_return_import_idx = Some(tr);
        let consumer = plan.export_adapters[i].stream_consumer.as_mut().expect("stream consumer");
        consumer.stream_read_idx = sr;
        consumer.stream_cancel_read_idx = sc;
        consumer.stream_drop_readable_idx = sd;
      } else if plan.export_adapters[i].is_async {
        let flat_res = cabi_flat_types(&plan.export_adapters[i].result.0);
        let tr_params = if flat_res.is_empty() {
          vec![]
        } else if flat_res.len() <= CABI_MAX_FLAT_PARAMS {
          flat_res
        } else {
          vec![ValType::I32]
        };
        let tr = plan.add_import(&export_mod, &format!("[task-return]{raw_sym}"), tr_params, vec![]);
        plan.export_adapters[i].task_return_import_idx = Some(tr);
      }
    }

    if plan.import_adapters.values().any(|a| a.is_async) {
      plan.add_import("$root", "[waitable-set-new]", vec![], vec![ValType::I32]);
      plan.add_import("$root", "[waitable-set-wait]", vec![ValType::I32, ValType::I32], vec![ValType::I32]);
      plan.add_import("$root", "[waitable-set-drop]", vec![ValType::I32], vec![]);
      plan.add_import("$root", "[waitable-join]", vec![ValType::I32, ValType::I32], vec![]);
      plan.add_import("$root", "[subtask-drop]", vec![ValType::I32], vec![]);
    }

    // Register custom `defwasm-import` Canonical ABI host imports.
    let mut import_keys: Vec<String> = plan.import_adapters.keys().cloned().collect();
    import_keys.sort();
    for k in import_keys {
      let adapter = plan.import_adapters.get(&k).expect("adapter key").clone();
      let import_symbol = if adapter.is_async && !adapter.symbol.starts_with("[async-lower]") {
        format!("[async-lower]{}", adapter.symbol)
      } else {
        adapter.symbol.clone()
      };
      let (wasm_params, wasm_results) = cabi_import_wasm_sig(&adapter);
      if let Some(&index) = plan.host_import_map.get(&(adapter.module.clone(), import_symbol.clone())) {
        let previous = &plan.host_imports[index as usize];
        if previous.params != wasm_params || previous.results != wasm_results {
          return Err(PerceusCodegenError::new(
            &k,
            format!(
              "conflicting Canonical ABI signatures for import `{}#{}`",
              adapter.module, import_symbol
            ),
          ));
        }
      }
      let idx = plan.add_import(&adapter.module, &import_symbol, wasm_params, wasm_results);
      plan.import_adapters.get_mut(&k).expect("adapter").host_import_idx = idx;
    }

    // Register `[resource-drop]<name>` host imports for all imported WIT resources referenced by retained adapters.
    let mut resources: BTreeMap<i32, (String, String)> = BTreeMap::new();
    for adapter in plan.import_adapters.values() {
      for (p_cabi, _) in &adapter.params {
        collect_cabi_resources(p_cabi, &mut resources);
      }
      collect_cabi_resources(&adapter.result.0, &mut resources);
    }
    for adapter in &plan.export_adapters {
      for (p_cabi, _) in &adapter.params {
        collect_cabi_resources(p_cabi, &mut resources);
      }
      collect_cabi_resources(&adapter.result.0, &mut resources);
    }
    for (desc_id, (interface, resource)) in resources {
      let drop_sym = format!("[resource-drop]{resource}");
      let drop_idx = plan.add_import(&interface, &drop_sym, vec![ValType::I32], vec![]);
      plan.resource_drop_hooks.push((desc_id, drop_idx));
    }
  }

  Ok(plan)
}

fn register_wasi_03_stdio_imports(plan: &mut ComponentModulePlan, iface: &str) {
  let m = format!("wasi:cli/{iface}@0.3.1");
  plan.add_import(&m, "[stream-new-0]write-via-stream", vec![], vec![ValType::I64]);
  plan.add_import(&m, "write-via-stream", vec![ValType::I32], vec![ValType::I32]);
  plan.add_import(
    &m,
    "[stream-write-0]write-via-stream",
    vec![ValType::I32, ValType::I32, ValType::I32],
    vec![ValType::I32],
  );
  plan.add_import(&m, "[stream-drop-writable-0]write-via-stream", vec![ValType::I32], vec![]);
  plan.add_import(
    &m,
    "[future-read-1]write-via-stream",
    vec![ValType::I32, ValType::I32],
    vec![ValType::I32],
  );
  plan.add_import(&m, "[future-drop-readable-1]write-via-stream", vec![ValType::I32], vec![]);
}

fn register_wasi_http_02_imports(plan: &mut ComponentModulePlan) {
  let ht = "wasi:http/types@0.2.12";
  let io_s = "wasi:io/streams@0.2.12";
  let io_e = "wasi:io/error@0.2.12";
  plan.add_import(ht, "[resource-drop]incoming-request", vec![ValType::I32], vec![]);
  plan.add_import(ht, "[method]incoming-request.method", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(
    ht,
    "[method]incoming-request.path-with-query",
    vec![ValType::I32, ValType::I32],
    vec![],
  );
  plan.add_import(ht, "[method]incoming-request.headers", vec![ValType::I32], vec![ValType::I32]);
  plan.add_import(ht, "[method]incoming-request.consume", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(ht, "[resource-drop]incoming-body", vec![ValType::I32], vec![]);
  plan.add_import(ht, "[method]incoming-body.stream", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(ht, "[constructor]fields", vec![], vec![ValType::I32]);
  plan.add_import(ht, "[resource-drop]fields", vec![ValType::I32], vec![]);
  plan.add_import(ht, "[method]fields.entries", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(
    ht,
    "[method]fields.append",
    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    vec![],
  );
  plan.add_import(ht, "[constructor]outgoing-response", vec![ValType::I32], vec![ValType::I32]);
  plan.add_import(ht, "[resource-drop]outgoing-response", vec![ValType::I32], vec![]);
  plan.add_import(
    ht,
    "[method]outgoing-response.set-status-code",
    vec![ValType::I32, ValType::I32],
    vec![ValType::I32],
  );
  plan.add_import(ht, "[method]outgoing-response.body", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(ht, "[resource-drop]outgoing-body", vec![ValType::I32], vec![]);
  plan.add_import(ht, "[method]outgoing-body.write", vec![ValType::I32, ValType::I32], vec![]);
  plan.add_import(
    ht,
    "[static]outgoing-body.finish",
    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    vec![],
  );
  plan.add_import(
    ht,
    "[static]response-outparam.set",
    vec![
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I64,
      ValType::I32,
      ValType::I32,
      ValType::I32,
      ValType::I32,
    ],
    vec![],
  );
  plan.add_import(
    io_s,
    "[method]input-stream.blocking-read",
    vec![ValType::I32, ValType::I64, ValType::I32],
    vec![],
  );
  plan.add_import(io_s, "[resource-drop]input-stream", vec![ValType::I32], vec![]);
  plan.add_import(
    io_s,
    "[method]output-stream.blocking-write-and-flush",
    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
    vec![],
  );
  plan.add_import(io_s, "[resource-drop]output-stream", vec![ValType::I32], vec![]);
  plan.add_import(io_e, "[resource-drop]error", vec![ValType::I32], vec![]);
}

fn cabi_import_wasm_sig(adapter: &CabiImportAdapter) -> (Vec<ValType>, Vec<ValType>) {
  let flat_params: Vec<ValType> = adapter.params.iter().flat_map(|(t, _)| cabi_flat_types(t)).collect();
  let max_flat_params = if adapter.is_async { 4 } else { CABI_MAX_FLAT_PARAMS };
  let mut wasm_params = if flat_params.len() > max_flat_params {
    vec![ValType::I32]
  } else {
    flat_params
  };
  if adapter.is_async {
    if !matches!(adapter.result.0, CabiType::Unit) {
      wasm_params.push(ValType::I32);
    }
    return (wasm_params, vec![ValType::I32]);
  }
  let flat_results = cabi_flat_types(&adapter.result.0);
  let wasm_results = if flat_results.len() > CABI_MAX_FLAT_RESULTS {
    wasm_params.push(ValType::I32);
    vec![]
  } else {
    flat_results
  };
  (wasm_params, wasm_results)
}

fn cabi_export_wasm_sig(adapter: &CabiExportAdapter) -> (Vec<ValType>, Vec<ValType>) {
  if adapter.stream_consumer.is_some() {
    return (vec![ValType::I32], vec![ValType::I32]);
  }
  let flat_params: Vec<ValType> = adapter.params.iter().flat_map(|(t, _)| cabi_flat_types(t)).collect();
  let wasm_params = if flat_params.len() > CABI_MAX_FLAT_PARAMS {
    vec![ValType::I32]
  } else {
    flat_params
  };
  if adapter.is_async {
    return (wasm_params, vec![]);
  }
  let flat_results = cabi_flat_types(&adapter.result.0);
  let wasm_results = if flat_results.len() > CABI_MAX_FLAT_RESULTS {
    vec![ValType::I32]
  } else {
    flat_results
  };
  (wasm_params, wasm_results)
}

fn scan_fn_wasi_usage(
  owner: &str,
  pf: &PerceusFn,
  options: &PerceusWasmOptions,
  plan: &mut ComponentModulePlan,
  registry: &mut TypeRegistry,
) -> Result<(), PerceusCodegenError> {
  let mut local_types = LocalEffTypeMap::new();
  for p in &pf.params {
    local_types.insert(p.local(), vec![p.ty.clone()]);
  }
  for e in &pf.body {
    scan_expr_wasi_usage(owner, e, options, plan, registry, &mut local_types)?;
  }
  Ok(())
}

fn require_wasi_component_capability(
  owner: &str,
  op: &str,
  options: &PerceusWasmOptions,
  allow_in_http: bool,
) -> Result<(), PerceusCodegenError> {
  if !options.wasi {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASM_CAPABILITY: `{op}` requires `calcit wasi --perceus` and is unavailable on freestanding `calcit wasm`"),
    ));
  }
  if options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      owner,
      format!("`{op}` requires `--boundary component` on `calcit wasi --perceus` (WASI 0.3.1 Component Model)"),
    ));
  }
  if options.world == WasiWorld::Http && !allow_in_http {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_CAPABILITY: `{op}` is not supported in `--world http` (`wasi:http/proxy@0.2.12`)"),
    ));
  }
  if options.world == WasiWorld::Realtime {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME_CAPABILITY: `{op}` is not supported in `--world realtime` (`{}`)",
        crate::realtime_server::MODULE
      ),
    ));
  }
  Ok(())
}

fn require_wasi_wait_capability(owner: &str, op: &str, options: &PerceusWasmOptions) -> Result<(), PerceusCodegenError> {
  if !options.wasi {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASM_CAPABILITY: `{op}` requires `calcit wasi --perceus` and is unavailable on freestanding `calcit wasm`"),
    ));
  }
  if options.world == WasiWorld::Http {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_CAPABILITY: `{op}` is not supported in `--world http` (`wasi:http/proxy@0.2.12`)"),
    ));
  }
  if options.world == WasiWorld::Realtime {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME_CAPABILITY: `{op}` is not supported in `--world realtime` (`{}`)",
        crate::realtime_server::MODULE
      ),
    ));
  }
  Ok(())
}

const PERCEUS_WASI_DB_SQL_MODULE: &str = "calcit:db/sql@0.1.0";
const PERCEUS_WASI_DB_KV_MODULE: &str = "calcit:db/kv@0.1.0";

fn is_perceus_reserved_wasi_http_module(module: &str) -> bool {
  ["wasi:http/", "wasi:io/", "wasi:clocks/", "wasi:cli/", "wasi:random/"]
    .iter()
    .any(|prefix| module.starts_with(prefix))
}

fn is_valid_cabi_http_header_struct(ty: &CabiType) -> bool {
  let CabiType::Struct { wit_fields, .. } = ty else {
    return false;
  };
  matches!(
    wit_fields.as_slice(),
    [(n0, CabiType::String), (n1, CabiType::Buffer)] if n0.ref_str() == "name" && n1.ref_str() == "value"
  )
}

fn validate_perceus_http_upstream_import(owner: &str, adapter: &CabiImportAdapter) -> Result<(), PerceusCodegenError> {
  use CalcitNumericRefinement::{UInt16, UInt32};
  let module = crate::http_outgoing::MODULE;
  let err = || {
    PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP_UPSTREAM: {owner} must match synchronous {module}.send (method, path, body, timeout-ms, max-response-bytes), {module}.send-with-headers (method, path, headers, body, timeout-ms, max-response-bytes), or {module}.send-to (upstream, method, path, headers, body, timeout-ms, max-response-bytes) -> Result<Response,Failure>"
      ),
    )
  };
  if adapter.is_async {
    return Err(err());
  }
  let params: Vec<&CabiType> = adapter.params.iter().map(|(t, _)| t).collect();
  let method_variants = match (adapter.symbol.as_str(), params.as_slice()) {
    (
      "send",
      [
        CabiType::Enum {
          wit_variants: method_vars, ..
        },
        CabiType::String,
        CabiType::Buffer,
        CabiType::Numeric(UInt32),
        CabiType::Numeric(UInt32),
      ],
    ) => method_vars,
    (
      "send-with-headers",
      [
        CabiType::Enum {
          wit_variants: method_vars, ..
        },
        CabiType::String,
        CabiType::List(req_hdr),
        CabiType::Buffer,
        CabiType::Numeric(UInt32),
        CabiType::Numeric(UInt32),
      ],
    ) if is_valid_cabi_http_header_struct(req_hdr.as_ref()) => method_vars,
    (
      "send-to",
      [
        CabiType::String,
        CabiType::Enum {
          wit_variants: method_vars, ..
        },
        CabiType::String,
        CabiType::List(req_hdr),
        CabiType::Buffer,
        CabiType::Numeric(UInt32),
        CabiType::Numeric(UInt32),
      ],
    ) if is_valid_cabi_http_header_struct(req_hdr.as_ref()) => method_vars,
    _ => return Err(err()),
  };
  let CabiType::Result(ok_ty, fail_ty) = &adapter.result.0 else {
    return Err(err());
  };
  let (
    CabiType::Struct {
      wit_fields: resp_fields, ..
    },
    CabiType::Enum {
      wit_variants: fail_variants,
      ..
    },
  ) = (ok_ty.as_ref(), fail_ty.as_ref())
  else {
    return Err(err());
  };
  let [
    (f0, CabiType::Buffer),
    (f1, CabiType::List(hdr_item)),
    (f2, CabiType::Numeric(UInt16)),
  ] = resp_fields.as_slice()
  else {
    return Err(err());
  };
  if [f0.ref_str(), f1.ref_str(), f2.ref_str()] != ["body", "headers", "status"] || !is_valid_cabi_http_header_struct(hdr_item.as_ref())
  {
    return Err(err());
  }
  let method_ok = method_variants
    .iter()
    .map(|(t, p)| (t.ref_str(), p.as_slice()))
    .eq([("get", &[][..]), ("post", &[][..])]);
  let failure_ok = fail_variants.iter().map(|(t, p)| (t.ref_str(), p.as_slice())).eq([
    ("capability-denied", &[][..]),
    ("deadline", &[][..]),
    ("invalid-limit", &[][..]),
    ("invalid-target", &[][..]),
    ("request-too-large", &[][..]),
    ("response-too-large", &[][..]),
    ("transport", &[CabiType::String][..]),
  ]);
  if !method_ok || !failure_ok {
    return Err(err());
  }
  Ok(())
}

fn pin_perceus_db_nominal_id<'a>(
  owner: &str,
  slot: &mut Option<&'a str>,
  id: &'a str,
  label: &str,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  if let Some(expected) = *slot
    && expected != id
  {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_DB_IMPORT: `{context}` must reuse the shared `{label}` nominal type `{expected}`, got `{id}`"),
    ));
  }
  *slot = Some(id);
  Ok(())
}

fn validate_perceus_db_error_type<'a>(
  owner: &str,
  ty: &'a CabiType,
  slot: &mut Option<&'a str>,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  const EXPECTED: [&str; 8] = [
    "backend",
    "capability-denied",
    "constraint-violation",
    "decode-error",
    "invalid-query",
    "timeout",
    "tx-error",
    "unsupported",
  ];
  let CabiType::Enum {
    base_key, wit_variants, ..
  } = ty
  else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_DB_IMPORT: `{context}` error type must be nominal enum `DbError`"),
    ));
  };
  let ok = wit_variants.len() == EXPECTED.len()
    && wit_variants
      .iter()
      .zip(EXPECTED.iter())
      .all(|((tag, payload), exp)| tag.ref_str() == *exp && matches!(payload.as_slice(), [CabiType::String]));
  if !ok {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP_DB_IMPORT: `{context}` `DbError` enum `{base_key}` must define alphabetical variants `{}` each carrying `String`",
        EXPECTED.join(", ")
      ),
    ));
  }
  pin_perceus_db_nominal_id(owner, slot, base_key.as_str(), "DbError", context)
}

fn validate_perceus_db_param_list<'a>(
  owner: &str,
  ty: &'a CabiType,
  slot: &mut Option<&'a str>,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  let CabiType::List(item) = ty else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_DB_IMPORT: `{context}` SQL params argument must be `List DbParam`"),
    ));
  };
  let CabiType::Enum {
    base_key, wit_variants: v, ..
  } = item.as_ref()
  else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_DB_IMPORT: `{context}` SQL params item type must be nominal enum `DbParam`"),
    ));
  };
  let ok = v.len() == 6
    && v[0].0.ref_str() == "bool-value"
    && matches!(v[0].1.as_slice(), [CabiType::Bool])
    && v[1].0.ref_str() == "bytes-value"
    && matches!(v[1].1.as_slice(), [CabiType::Buffer])
    && v[2].0.ref_str() == "float-value"
    && matches!(v[2].1.as_slice(), [CabiType::Numeric(CalcitNumericRefinement::Float64)])
    && v[3].0.ref_str() == "int-value"
    && matches!(v[3].1.as_slice(), [CabiType::Numeric(CalcitNumericRefinement::Int64)])
    && v[4].0.ref_str() == "null-value"
    && v[4].1.is_empty()
    && v[5].0.ref_str() == "text-value"
    && matches!(v[5].1.as_slice(), [CabiType::String]);
  if !ok {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP_DB_IMPORT: `{context}` `DbParam` enum `{base_key}` must define exact alphabetical variants `:bool-value Bool`, `:bytes-value Buffer`, `:float-value Float64`, `:int-value Int64`, `:null-value`, `:text-value String`"
      ),
    ));
  }
  pin_perceus_db_nominal_id(owner, slot, base_key.as_str(), "DbParam", context)
}

fn validate_perceus_db_exec_result<'a>(
  owner: &str,
  ty: &'a CabiType,
  slot: &mut Option<&'a str>,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  let CabiType::Struct { base_key, wit_fields, .. } = ty else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_DB_IMPORT: `{context}` ok result must be nominal struct `DbExecResult`"),
    ));
  };
  let ok = matches!(
    wit_fields.as_slice(),
    [(f0, CabiType::Option(inner)), (f1, CabiType::Numeric(CalcitNumericRefinement::UInt64))]
      if f0.ref_str() == "last-insert-id"
        && matches!(inner.as_ref(), CabiType::Numeric(CalcitNumericRefinement::Int64))
        && f1.ref_str() == "rows-affected"
  );
  if !ok {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP_DB_IMPORT: `{context}` `DbExecResult` struct `{base_key}` must define `(:last-insert-id (Option Int64)) (:rows-affected UInt64)`"
      ),
    ));
  }
  pin_perceus_db_nominal_id(owner, slot, base_key.as_str(), "DbExecResult", context)
}

fn validate_perceus_db_query_result<'a>(
  owner: &str,
  ty: &'a CabiType,
  slot: &mut Option<&'a str>,
  context: &str,
) -> Result<(), PerceusCodegenError> {
  let CabiType::Struct { base_key, wit_fields, .. } = ty else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_DB_IMPORT: `{context}` ok result must be nominal struct `DbQueryResult`"),
    ));
  };
  let ok = matches!(
    wit_fields.as_slice(),
    [(f0, CabiType::List(col)), (f1, CabiType::String)]
      if f0.ref_str() == "columns" && matches!(col.as_ref(), CabiType::String) && f1.ref_str() == "rows-json"
  );
  if !ok {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP_DB_IMPORT: `{context}` `DbQueryResult` struct `{base_key}` must define `(:columns (List String)) (:rows-json String)`"
      ),
    ));
  }
  pin_perceus_db_nominal_id(owner, slot, base_key.as_str(), "DbQueryResult", context)
}

fn validate_perceus_http_imports(
  allow_custom_imports: bool,
  import_adapters: &HashMap<String, CabiImportAdapter>,
) -> Result<(), PerceusCodegenError> {
  let mut owners: Vec<&String> = import_adapters.keys().collect();
  owners.sort();

  let mut db_error_id: Option<&str> = None;
  let mut db_param_id: Option<&str> = None;
  let mut db_exec_result_id: Option<&str> = None;
  let mut db_query_result_id: Option<&str> = None;

  for owner_key in owners {
    let owner = owner_key.as_str();
    let adapter = &import_adapters[owner_key];
    if adapter.module == crate::http_outgoing::MODULE {
      validate_perceus_http_upstream_import(owner, adapter)?;
      continue;
    }
    if !matches!(adapter.module.as_str(), PERCEUS_WASI_DB_SQL_MODULE | PERCEUS_WASI_DB_KV_MODULE) {
      if allow_custom_imports {
        if is_perceus_reserved_wasi_http_module(&adapter.module) {
          return Err(PerceusCodegenError::new(
            owner,
            format!(
              "E_WASI_HTTP_IMPORT: `{owner}` declares reserved WASI HTTP import `{}`; compiler-managed WASI interfaces cannot be overridden",
              adapter.module
            ),
          ));
        }
        if adapter.is_async {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_IMPORT: async `defwasm-import` `{owner}` is not supported in synchronous Preview 2 `--world http`"),
          ));
        }
        continue;
      }
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_WASM_CAPABILITY: `{owner}` declares custom WASM import `{}`; only `calcit:db/sql@0.1.0`, `calcit:db/kv@0.1.0` and `calcit:http/upstream@0.1.0` are permitted on `calcit wasi --world http` (pass `--emit-core` to emit a composable core module)",
          adapter.module
        ),
      ));
    }

    let context = format!("{owner} ({}.{})", adapter.module, adapter.symbol);
    if adapter.is_async {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_WASI_HTTP_DB_IMPORT: `{context}` must be a synchronous import; async Task imports are not supported on `calcit:db@0.1.0`"
        ),
      ));
    }
    let CabiType::Result(ok_type, err_type) = &adapter.result.0 else {
      return Err(PerceusCodegenError::new(
        owner,
        format!("E_WASI_HTTP_DB_IMPORT: `{context}` return schema must be `Result <Ok> DbError`"),
      ));
    };
    validate_perceus_db_error_type(owner, err_type.as_ref(), &mut db_error_id, &context)?;

    let params: Vec<&CabiType> = adapter.params.iter().map(|(t, _)| t).collect();
    match (adapter.module.as_str(), adapter.symbol.as_str()) {
      (PERCEUS_WASI_DB_SQL_MODULE, sym @ ("query" | "exec")) => {
        let [sql, sql_params] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects `(String, List DbParam)` parameters"),
          ));
        };
        if !matches!(sql, CabiType::String) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` first parameter must be `String`"),
          ));
        }
        validate_perceus_db_param_list(owner, sql_params, &mut db_param_id, &context)?;
        if sym == "query" {
          validate_perceus_db_query_result(owner, ok_type.as_ref(), &mut db_query_result_id, &context)?;
        } else {
          validate_perceus_db_exec_result(owner, ok_type.as_ref(), &mut db_exec_result_id, &context)?;
        }
      }
      (PERCEUS_WASI_DB_SQL_MODULE, "tx-begin") => {
        if !params.is_empty() {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects 0 parameters"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Numeric(CalcitNumericRefinement::UInt64)) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` ok result must be `UInt64`"),
          ));
        }
      }
      (PERCEUS_WASI_DB_SQL_MODULE, sym @ ("tx-query" | "tx-exec")) => {
        let [tx_id, sql, sql_params] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects `(UInt64, String, List DbParam)` parameters"),
          ));
        };
        if !matches!(tx_id, CabiType::Numeric(CalcitNumericRefinement::UInt64)) || !matches!(sql, CabiType::String) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects `(UInt64, String, List DbParam)` parameters"),
          ));
        }
        validate_perceus_db_param_list(owner, sql_params, &mut db_param_id, &context)?;
        if sym == "tx-query" {
          validate_perceus_db_query_result(owner, ok_type.as_ref(), &mut db_query_result_id, &context)?;
        } else {
          validate_perceus_db_exec_result(owner, ok_type.as_ref(), &mut db_exec_result_id, &context)?;
        }
      }
      (PERCEUS_WASI_DB_SQL_MODULE, "tx-commit" | "tx-rollback") => {
        let [tx_id] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects `(UInt64)` parameter"),
          ));
        };
        if !matches!(tx_id, CabiType::Numeric(CalcitNumericRefinement::UInt64)) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` parameter must be `UInt64`"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Unit) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` ok result must be `Unit`"),
          ));
        }
      }
      (PERCEUS_WASI_DB_KV_MODULE, "get") => {
        let [key] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects `(String)` parameter"),
          ));
        };
        if !matches!(key, CabiType::String) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` parameter must be `String`"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Option(inner) if matches!(inner.as_ref(), CabiType::Buffer)) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` ok result must be `Option Buffer`"),
          ));
        }
      }
      (PERCEUS_WASI_DB_KV_MODULE, "set") => {
        let [key, value, ttl_ms] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects `(String, Buffer, Option UInt64)` parameters"),
          ));
        };
        let ttl_ok = matches!(
          ttl_ms,
          CabiType::Option(inner) if matches!(inner.as_ref(), CabiType::Numeric(CalcitNumericRefinement::UInt64))
        );
        if !matches!(key, CabiType::String) || !matches!(value, CabiType::Buffer) || !ttl_ok {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects `(String, Buffer, Option UInt64)` parameters"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Unit) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` ok result must be `Unit`"),
          ));
        }
      }
      (PERCEUS_WASI_DB_KV_MODULE, "delete") => {
        let [key] = params.as_slice() else {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` expects `(String)` parameter"),
          ));
        };
        if !matches!(key, CabiType::String) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` parameter must be `String`"),
          ));
        }
        if !matches!(ok_type.as_ref(), CabiType::Bool) {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_WASI_HTTP_DB_IMPORT: `{context}` ok result must be `Bool`"),
          ));
        }
      }
      _ => {
        return Err(PerceusCodegenError::new(
          owner,
          format!("E_WASI_HTTP_DB_IMPORT: `{context}` is not part of the pinned `calcit:db@0.1.0` contract"),
        ));
      }
    }
  }
  Ok(())
}

fn collect_referenced_expr_defs(expr: &PerceusExpr, out: &mut HashSet<String>) {
  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      collect_referenced_expr_defs(body, out);
    }
    PerceusExprKind::Let { init, body, .. } => {
      collect_referenced_expr_defs(init, out);
      for b in body {
        collect_referenced_expr_defs(b, out);
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_referenced_expr_defs(cond, out);
      collect_referenced_expr_defs(then_branch, out);
      collect_referenced_expr_defs(else_branch, out);
    }
    PerceusExprKind::Do(items)
    | PerceusExprKind::Recur(items)
    | PerceusExprKind::ListLiteral { elements: items, .. }
    | PerceusExprKind::SetLiteral { elements: items, .. } => {
      for item in items {
        collect_referenced_expr_defs(item, out);
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_referenced_expr_defs(k, out);
        collect_referenced_expr_defs(v, out);
      }
    }
    PerceusExprKind::Lambda { func, .. } => {
      for b in &func.body {
        collect_referenced_expr_defs(b, out);
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      collect_referenced_expr_defs(callee, out);
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      out.insert(format!("{callee_ns}/{callee_def}"));
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::GlobalRef { ns, def, .. } => {
      out.insert(format!("{ns}/{def}"));
    }
    PerceusExprKind::CallProc { args, .. } | PerceusExprKind::EnumConstruct { payloads: args, .. } => {
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::CallMethod { receiver, args, .. } => {
      collect_referenced_expr_defs(receiver, out);
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_referenced_expr_defs(trait_ref, out);
      collect_referenced_expr_defs(receiver, out);
      for a in args {
        collect_referenced_expr_defs(a, out);
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_referenced_expr_defs(v, out);
      }
    }
    PerceusExprKind::StructFieldGet { target, .. }
    | PerceusExprKind::AnyBox { value: target, .. }
    | PerceusExprKind::AnyDowncast { boxed: target, .. }
    | PerceusExprKind::DynBox { value: target, .. } => {
      collect_referenced_expr_defs(target, out);
    }
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      collect_referenced_expr_defs(target, out);
      for u in updates {
        collect_referenced_expr_defs(&u.value, out);
      }
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          collect_referenced_expr_defs(&u.value, out);
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          collect_referenced_expr_defs(v, out);
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for p in payloads {
          collect_referenced_expr_defs(p, out);
        }
      }
    },
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      collect_referenced_expr_defs(scrutinee, out);
      for arm in arms {
        collect_referenced_expr_defs(&arm.body, out);
      }
    }
    PerceusExprKind::ResetRef { target, value } => {
      collect_referenced_expr_defs(target, out);
      collect_referenced_expr_defs(value, out);
    }
    _ => {}
  }
}

fn collect_referenced_program_defs(program: &PerceusProgram) -> HashSet<String> {
  let mut out = HashSet::new();
  for module in program.modules.values() {
    for def in module.defs.values() {
      match &def.kind {
        PerceusDefKind::Function(pf) => {
          if !matches!(pf.export_kind, TypedExportKind::WasmImport { .. }) {
            for e in &pf.body {
              collect_referenced_expr_defs(e, &mut out);
            }
          }
        }
        PerceusDefKind::GlobalRef { init, .. } => {
          collect_referenced_expr_defs(init, &mut out);
        }
        PerceusDefKind::Const(init) => {
          collect_referenced_expr_defs(init, &mut out);
        }
        PerceusDefKind::ImplDef(impl_block) => {
          for (_, m) in &impl_block.methods {
            collect_referenced_expr_defs(m, &mut out);
          }
        }
        _ => {}
      }
    }
  }
  out
}

fn validate_perceus_realtime_outbound_frame(definition: &str, ty: &CabiType) -> Result<(), PerceusCodegenError> {
  let CabiType::Struct { wit_fields, .. } = ty else {
    return Err(PerceusCodegenError::new(
      definition,
      format!(
        "E_WASI_REALTIME_SIGNATURE: `{definition}` must use `OutboundFrame` struct `(sid: UInt32, payload: String)` in declaration order"
      ),
    ));
  };
  let [(t0, f0), (t1, f1)] = wit_fields.as_slice() else {
    return Err(PerceusCodegenError::new(
      definition,
      format!(
        "E_WASI_REALTIME_SIGNATURE: `{definition}` `OutboundFrame` must declare exactly fields `(sid: UInt32, payload: String)` in order"
      ),
    ));
  };
  let matches_fields = t0.ref_str() == "sid"
    && matches!(f0, CabiType::Numeric(CalcitNumericRefinement::UInt32))
    && t1.ref_str() == "payload"
    && matches!(f1, CabiType::String);
  if !matches_fields {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME_SIGNATURE: `{definition}` `OutboundFrame` fields must match WIT order `(sid: UInt32, payload: String)`"),
    ));
  }
  Ok(())
}

fn validate_perceus_realtime_step_result(definition: &str, ty: &CabiType) -> Result<(), PerceusCodegenError> {
  let CabiType::Struct { wit_fields, .. } = ty else {
    return Err(PerceusCodegenError::new(
      definition,
      format!(
        "E_WASI_REALTIME_SIGNATURE: `{definition}` ok result must be `StepResult` struct `(frames: List OutboundFrame, dirty: Bool, reel-length: UInt32)`"
      ),
    ));
  };
  let [(t0, f0), (t1, f1), (t2, f2)] = wit_fields.as_slice() else {
    return Err(PerceusCodegenError::new(
      definition,
      format!(
        "E_WASI_REALTIME_SIGNATURE: `{definition}` `StepResult` must declare exactly fields `(frames, dirty, reel-length)` in order"
      ),
    ));
  };
  if t0.ref_str() != "frames" || t1.ref_str() != "dirty" || t2.ref_str() != "reel-length" {
    return Err(PerceusCodegenError::new(
      definition,
      format!(
        "E_WASI_REALTIME_SIGNATURE: `{definition}` `StepResult` fields must match WIT declaration order `(frames, dirty, reel-length)`"
      ),
    ));
  }
  let CabiType::List(frame_ty) = f0 else {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME_SIGNATURE: `{definition}` `StepResult.:frames` must be `List OutboundFrame`"),
    ));
  };
  validate_perceus_realtime_outbound_frame(definition, frame_ty.as_ref())?;
  if !matches!(f1, CabiType::Bool) || !matches!(f2, CabiType::Numeric(CalcitNumericRefinement::UInt32)) {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME_SIGNATURE: `{definition}` `StepResult` expects `:dirty Bool` and `:reel-length UInt32`"),
    ));
  }
  Ok(())
}

fn validate_perceus_realtime_engine_error(definition: &str, ty: &CabiType) -> Result<(), PerceusCodegenError> {
  let CabiType::Enum { wit_variants, .. } = ty else {
    return Err(PerceusCodegenError::new(
      definition,
      format!("E_WASI_REALTIME_SIGNATURE: `{definition}` error result must be `EngineError` enum"),
    ));
  };
  let matches_variants = wit_variants.iter().map(|(tag, payload)| (tag.ref_str(), payload.as_slice())).eq([
    ("invalid-wire", &[CabiType::String][..]),
    ("invalid-snapshot", &[CabiType::String][..]),
    ("unknown-op", &[CabiType::String][..]),
  ]);
  if !matches_variants {
    return Err(PerceusCodegenError::new(
      definition,
      format!(
        "E_WASI_REALTIME_SIGNATURE: `{definition}` `EngineError` variants must match WIT declaration order `(invalid-wire String, invalid-snapshot String, unknown-op String)`"
      ),
    ));
  }
  Ok(())
}

fn validate_perceus_realtime_adapter_signature(adapter: &CabiExportAdapter) -> Result<(), PerceusCodegenError> {
  use crate::realtime_server::{MODULE, REQUIRED_EXPORTS};
  use CalcitNumericRefinement::{UInt32, UInt64};

  let param_types: Vec<&CabiType> = adapter.params.iter().map(|(t, _)| t).collect();
  let res_ty = &adapter.result.0;
  let def = &adapter.owner;

  match adapter.raw_symbol.as_str() {
    "init-state" => {
      if !matches!(param_types.as_slice(), [CabiType::String]) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME_SIGNATURE: `{def}` must take `(String)` and return `Result Unit EngineError`"),
        ));
      }
      let CabiType::Result(ok_ty, err_ty) = res_ty else {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME_SIGNATURE: `{def}` must return `Result Unit EngineError`"),
        ));
      };
      if !matches!(ok_ty.as_ref(), CabiType::Unit) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME_SIGNATURE: `{def}` ok result must be `Unit`"),
        ));
      }
      validate_perceus_realtime_engine_error(def, err_ty.as_ref())
    }
    "on-connect" | "on-disconnect" => {
      if !matches!(param_types.as_slice(), [CabiType::Numeric(UInt32), CabiType::Numeric(UInt64)]) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME_SIGNATURE: `{def}` must take `(UInt32, UInt64)` and return `Result StepResult EngineError`"),
        ));
      }
      let CabiType::Result(ok_ty, err_ty) = res_ty else {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME_SIGNATURE: `{def}` must return `Result StepResult EngineError`"),
        ));
      };
      validate_perceus_realtime_step_result(def, ok_ty.as_ref())?;
      validate_perceus_realtime_engine_error(def, err_ty.as_ref())
    }
    "on-message" => {
      if !matches!(
        param_types.as_slice(),
        [
          CabiType::Numeric(UInt32),
          CabiType::String,
          CabiType::String,
          CabiType::Numeric(UInt64)
        ]
      ) {
        return Err(PerceusCodegenError::new(
          def,
          format!(
            "E_WASI_REALTIME_SIGNATURE: `{def}` must take `(UInt32, String, String, UInt64)` and return `Result StepResult EngineError`"
          ),
        ));
      }
      let CabiType::Result(ok_ty, err_ty) = res_ty else {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME_SIGNATURE: `{def}` must return `Result StepResult EngineError`"),
        ));
      };
      validate_perceus_realtime_step_result(def, ok_ty.as_ref())?;
      validate_perceus_realtime_engine_error(def, err_ty.as_ref())
    }
    "export-snapshot" => {
      if !param_types.is_empty() || !matches!(res_ty, CabiType::String) {
        return Err(PerceusCodegenError::new(
          def,
          format!("E_WASI_REALTIME_SIGNATURE: `{def}` must take `()` and return `String`"),
        ));
      }
      Ok(())
    }
    other => Err(PerceusCodegenError::new(
      def,
      format!(
        "E_WASI_REALTIME_EXPORT: `{def}` declares unsupported export `{other}`; `--world realtime` (`{MODULE}`) only exports {}",
        REQUIRED_EXPORTS.join(", ")
      ),
    )),
  }
}

fn validate_component_export_symbols(export_adapters: &[CabiExportAdapter]) -> Result<(), PerceusCodegenError> {
  let mut claimed_symbols: HashMap<&str, &str> = HashMap::new();
  for adapter in export_adapters {
    if matches!(adapter.emitted_symbol.as_str(), "memory" | "cabi_realloc") {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASM_EXPORT_COLLISION: `{}` exports reserved Component ABI symbol `{}`",
          adapter.owner, adapter.emitted_symbol
        ),
      ));
    }
    if let Some(prev_owner) = claimed_symbols.insert(adapter.emitted_symbol.as_str(), adapter.owner.as_str()) {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASM_EXPORT_COLLISION: Component export symbol `{}` collides between `{prev_owner}` and `{}`",
          adapter.emitted_symbol, adapter.owner
        ),
      ));
    }
    if let Some(post_sym) = adapter.post_return_symbol.as_deref()
      && let Some(prev_owner) = claimed_symbols.insert(post_sym, adapter.owner.as_str())
    {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASM_EXPORT_COLLISION: Component post-return symbol `{post_sym}` collides between `{prev_owner}` and `{}`",
          adapter.owner
        ),
      ));
    }
    if let Some(sc) = adapter.stream_consumer.as_ref()
      && let Some(prev_owner) = claimed_symbols.insert(sc.callback_symbol.as_str(), adapter.owner.as_str())
    {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASM_EXPORT_COLLISION: Component callback symbol `{}` collides between `{prev_owner}` and `{}`",
          sc.callback_symbol, adapter.owner
        ),
      ));
    }
  }
  Ok(())
}

fn validate_perceus_realtime_component(
  allow_custom_imports: bool,
  import_adapters: &HashMap<String, CabiImportAdapter>,
  export_adapters: &[CabiExportAdapter],
) -> Result<(), PerceusCodegenError> {
  use crate::realtime_server::{MODULE, REQUIRED_EXPORTS};

  if !allow_custom_imports && !import_adapters.is_empty() {
    let mut owners: Vec<&String> = import_adapters.keys().collect();
    owners.sort();
    let owner = owners[0];
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME_IMPORT: `{owner}` declares custom WASM import, which is disallowed in `--world realtime` without `--emit-core`"
      ),
    ));
  }

  let mut found: HashMap<&str, &str> = HashMap::new();
  let mut claimed_symbols: HashMap<&str, &str> = HashMap::new();
  for adapter in export_adapters {
    if let Some(prev_owner) = claimed_symbols.insert(adapter.emitted_symbol.as_str(), adapter.owner.as_str()) {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASI_REALTIME_EXPORT: `--world realtime` (`{MODULE}`) export symbol `{}` collides between `{prev_owner}` and `{}`",
          adapter.emitted_symbol, adapter.owner
        ),
      ));
    }
    if let Some(post_sym) = adapter.post_return_symbol.as_deref()
      && let Some(prev_owner) = claimed_symbols.insert(post_sym, adapter.owner.as_str())
    {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASI_REALTIME_EXPORT: `--world realtime` (`{MODULE}`) export symbol `{post_sym}` collides between `{prev_owner}` and `{}`",
          adapter.owner
        ),
      ));
    }
    if !allow_custom_imports && !REQUIRED_EXPORTS.contains(&adapter.raw_symbol.as_str()) {
      return Err(PerceusCodegenError::new(
        &adapter.owner,
        format!(
          "E_WASI_REALTIME_EXPORT: `{}` declares unexpected export `{}`; `--world realtime` (`{MODULE}`) exports {}",
          adapter.owner,
          adapter.raw_symbol,
          REQUIRED_EXPORTS.join(", ")
        ),
      ));
    }
    if REQUIRED_EXPORTS.contains(&adapter.raw_symbol.as_str()) {
      if let Some(interface) = &adapter.interface {
        return Err(PerceusCodegenError::new(
          &adapter.owner,
          format!(
            "E_WASI_REALTIME_EXPORT: `{}` declares WIT interface `{interface}`, but `--world realtime` (`{MODULE}`) exports top-level world functions only",
            adapter.owner
          ),
        ));
      }
      validate_perceus_realtime_adapter_signature(adapter)?;
      if let Some(prev_owner) = found.insert(adapter.raw_symbol.as_str(), adapter.owner.as_str()) {
        return Err(PerceusCodegenError::new(
          &adapter.owner,
          format!(
            "E_WASI_REALTIME_EXPORT: duplicate `--world realtime` (`{MODULE}`) export `{}` declared by both `{prev_owner}` and `{}`",
            adapter.raw_symbol, adapter.owner
          ),
        ));
      }
    }
  }

  let missing: Vec<&str> = REQUIRED_EXPORTS
    .iter()
    .copied()
    .filter(|required| !found.contains_key(required))
    .collect();
  if !missing.is_empty() {
    return Err(PerceusCodegenError::new(
      "wasi_realtime",
      format!(
        "E_WASI_REALTIME_EXPORT: `--world realtime` (`{MODULE}`) requires `defwasm-export` definitions for {}; missing: {}",
        REQUIRED_EXPORTS.join(", "),
        missing.join(", ")
      ),
    ));
  }
  Ok(())
}

fn scan_expr_wasi_usage(
  owner: &str,
  expr: &PerceusExpr,
  options: &PerceusWasmOptions,
  plan: &mut ComponentModulePlan,
  registry: &mut TypeRegistry,
  local_types: &mut LocalEffTypeMap,
) -> Result<(), PerceusCodegenError> {
  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      scan_expr_wasi_usage(owner, body, options, plan, registry, local_types)?;
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_eff = resolve_effective_expr_type(init, local_types);
      scan_expr_wasi_usage(owner, init, options, plan, registry, local_types)?;
      let key = binding.local();
      local_types.entry(key.clone()).or_default().push(init_eff);
      for b in body {
        scan_expr_wasi_usage(owner, b, options, plan, registry, local_types)?;
      }
      if let Some(st) = local_types.get_mut(&key) {
        st.pop();
      }
    }
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      scan_expr_wasi_usage(owner, cond, options, plan, registry, local_types)?;
      scan_expr_wasi_usage(owner, then_branch, options, plan, registry, local_types)?;
      scan_expr_wasi_usage(owner, else_branch, options, plan, registry, local_types)?;
    }
    PerceusExprKind::Do(items)
    | PerceusExprKind::Recur(items)
    | PerceusExprKind::ListLiteral { elements: items, .. }
    | PerceusExprKind::SetLiteral { elements: items, .. } => {
      for item in items {
        scan_expr_wasi_usage(owner, item, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        scan_expr_wasi_usage(owner, k, options, plan, registry, local_types)?;
        scan_expr_wasi_usage(owner, v, options, plan, registry, local_types)?;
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
        scan_expr_wasi_usage(owner, b, options, plan, registry, &mut inner)?;
      }
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      scan_expr_wasi_usage(owner, callee, options, plan, registry, local_types)?;
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
      if callee_ns.as_ref() == "calcit.core" {
        match callee_def.as_ref() {
          "println" | "echo" => {
            if options.wasi && options.world == WasiWorld::Realtime {
              return Err(PerceusCodegenError::new(
                owner,
                format!(
                  "E_WASI_REALTIME_CAPABILITY: `println` / `eprintln` / `echo` are not supported in `--world realtime` (`{}`)",
                  crate::realtime_server::MODULE
                ),
              ));
            }
            if options.wasi && options.boundary == WasmBoundary::Component {
              plan.uses_stdout = true;
            }
          }
          "eprintln" => {
            if options.wasi && options.world == WasiWorld::Realtime {
              return Err(PerceusCodegenError::new(
                owner,
                format!(
                  "E_WASI_REALTIME_CAPABILITY: `println` / `eprintln` / `echo` are not supported in `--world realtime` (`{}`)",
                  crate::realtime_server::MODULE
                ),
              ));
            }
            if options.wasi && options.boundary == WasmBoundary::Component {
              plan.uses_stderr = true;
            }
          }
          "&apply-proc" => {
            if options.wasi
              && options.boundary == WasmBoundary::Component
              && matches!(args.first().map(|a| &a.kind), Some(PerceusExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Str(s))) if s.as_ref() == "raise")
            {
              plan.uses_stderr = true;
            }
          }
          "get-args" | "&get-args" => {
            require_wasi_wait_capability(owner, "get-args", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_args = true;
            } else {
              plan.uses_preview1_args = true;
              plan.needs_utf8_validator = true;
            }
          }
          "get-env" | "&get-env" => {
            require_wasi_clock_or_random_capability(owner, "get-env", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_env = true;
            } else {
              plan.uses_preview1_env = true;
              plan.needs_utf8_validator = true;
            }
          }
          "quit!" => {
            if !options.wasi {
              return Err(PerceusCodegenError::new(
                owner,
                "E_WASM_CAPABILITY: `quit!` requires `calcit wasi --perceus`",
              ));
            }
            if options.world == WasiWorld::Http {
              return Err(PerceusCodegenError::new(
                owner,
                "E_WASI_HTTP_CAPABILITY: `quit!` is not supported in `--world http`",
              ));
            }
            if options.world == WasiWorld::Realtime {
              return Err(PerceusCodegenError::new(
                owner,
                format!(
                  "E_WASI_REALTIME_CAPABILITY: `quit!` is not supported in `--world realtime` (`{}`); return `Result :err` instead",
                  crate::realtime_server::MODULE
                ),
              ));
            }
            if options.boundary == WasmBoundary::Component {
              plan.uses_exit = true;
            } else {
              plan.uses_preview1_quit = true;
            }
          }
          "read-stdin-text" | "&read-stdin-text" => {
            require_wasi_component_capability(owner, "read-stdin-text", options, false)?;
            plan.uses_stdin = true;
          }
          "wait-ms" | "&wait-ms" => {
            require_wasi_wait_capability(owner, callee_def.as_ref(), options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_wait = true;
            } else {
              plan.uses_preview1_poll = true;
            }
          }
          "monotonic-time-ms" => {
            require_wasi_clock_or_random_capability(owner, "monotonic-time-ms", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_monotonic_clock = true;
            } else {
              plan.uses_preview1_clock = true;
            }
          }
          "unix-time-ms" => {
            require_wasi_clock_or_random_capability(owner, "unix-time-ms", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_wall_clock = true;
            } else {
              plan.uses_preview1_clock = true;
            }
          }
          "secure-random-bytes" | "&secure-random-bytes" => {
            require_wasi_clock_or_random_capability(owner, callee_def.as_ref(), options)?;
            if callee_def.as_ref() == "secure-random-bytes" {
              let _ = registry.intern_string(b"secure-random-bytes failed");
              let _ = registry.intern_string(b"secure-random-bytes expected an integer byte count in 0..65536");
            }
            if options.boundary == WasmBoundary::Component {
              plan.uses_random = true;
            } else {
              plan.uses_preview1_random = true;
            }
          }
          "fs:path" | "fs-path:to-string" => {
            let fsp = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(Vec::new())));
            plan.fs_path_layout = ensure_struct_layout(registry, None, fsp.as_ref());
          }
          "fs-path:read-text" | "fs-path:read-bytes" => {
            require_wasi_wait_capability(owner, "FsPath .read-text", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read = true;
            } else {
              plan.uses_preview1_fs_read = true;
              plan.needs_utf8_validator = true;
            }
          }
          "fs-path:write-text" | "fs-path:write-text!" | "fs-path:write-bytes" | "fs-path:write-bytes!" => {
            require_wasi_wait_capability(owner, "FsPath .write-text!", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_write = true;
            } else {
              plan.uses_preview1_fs_write = true;
            }
          }
          "read-dir" | "&fs-read-dir" | "fs-path:read-dir" | "fs-path:walk-dir" | "try-read-dir" => {
            require_wasi_wait_capability(owner, "&fs-read-dir", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read_dir = true;
            } else {
              plan.uses_preview1_fs_read_dir = true;
              plan.needs_utf8_validator = true;
            }
          }
          "consume-readable-byte-stream" => {
            validate_consume_stream_call_static(owner, args, options, plan)?;
          }
          _ => {}
        }
      }
    }
    PerceusExprKind::CallProc { proc, args } => {
      if matches!(proc, CalcitProc::Raise) && options.wasi && options.boundary == WasmBoundary::Component {
        plan.uses_stderr = true;
      }
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
      match proc {
        CalcitProc::GetArgs => {
          require_wasi_wait_capability(owner, "get-args", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_args = true;
          } else {
            plan.uses_preview1_args = true;
            plan.needs_utf8_validator = true;
          }
        }
        CalcitProc::GetEnv => {
          require_wasi_clock_or_random_capability(owner, "get-env", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_env = true;
          } else {
            plan.uses_preview1_env = true;
            plan.needs_utf8_validator = true;
          }
        }
        CalcitProc::Quit => {
          if !options.wasi {
            return Err(PerceusCodegenError::new(
              owner,
              "E_WASM_CAPABILITY: `quit!` requires `calcit wasi --perceus`",
            ));
          }
          if options.world == WasiWorld::Http {
            return Err(PerceusCodegenError::new(
              owner,
              "E_WASI_HTTP_CAPABILITY: `quit!` is not supported in `--world http`",
            ));
          }
          if options.world == WasiWorld::Realtime {
            return Err(PerceusCodegenError::new(
              owner,
              format!(
                "E_WASI_REALTIME_CAPABILITY: `quit!` is not supported in `--world realtime` (`{}`); return `Result :err` instead",
                crate::realtime_server::MODULE
              ),
            ));
          }
          if options.boundary == WasmBoundary::Component {
            plan.uses_exit = true;
          } else {
            plan.uses_preview1_quit = true;
          }
        }
        CalcitProc::NativeReadStdinText => {
          require_wasi_component_capability(owner, "read-stdin-text", options, false)?;
          plan.uses_stdin = true;
        }
        CalcitProc::NativeWaitMs => {
          require_wasi_wait_capability(owner, "&wait-ms", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_wait = true;
          } else {
            plan.uses_preview1_poll = true;
          }
        }
        CalcitProc::MonotonicTimeMs => {
          require_wasi_clock_or_random_capability(owner, "monotonic-time-ms", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_monotonic_clock = true;
          } else {
            plan.uses_preview1_clock = true;
          }
        }
        CalcitProc::UnixTimeMs => {
          require_wasi_clock_or_random_capability(owner, "unix-time-ms", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_wall_clock = true;
          } else {
            plan.uses_preview1_clock = true;
          }
        }
        CalcitProc::NativeSecureRandomBytes => {
          require_wasi_clock_or_random_capability(owner, "&secure-random-bytes", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_random = true;
          } else {
            plan.uses_preview1_random = true;
          }
        }
        CalcitProc::NativeFsReadText | CalcitProc::NativeFsReadBytes => {
          require_wasi_wait_capability(owner, "FsPath .read-text", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_fs_read = true;
          } else {
            plan.uses_preview1_fs_read = true;
            plan.needs_utf8_validator = true;
          }
        }
        CalcitProc::NativeFsWriteText | CalcitProc::NativeFsWriteBytes => {
          require_wasi_wait_capability(owner, "FsPath .write-text!", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_fs_write = true;
          } else {
            plan.uses_preview1_fs_write = true;
          }
        }
        CalcitProc::NativeFsReadDir => {
          require_wasi_wait_capability(owner, "&fs-read-dir", options)?;
          if options.boundary == WasmBoundary::Component {
            plan.uses_fs_read_dir = true;
          } else {
            plan.uses_preview1_fs_read_dir = true;
            plan.needs_utf8_validator = true;
          }
        }
        _ => {}
      }
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      scan_expr_wasi_usage(owner, receiver, options, plan, registry, local_types)?;
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
      let r_ty = resolve_effective_expr_type(receiver, local_types);
      let r_clean = unwrap_schema_alias(r_ty.as_ref()).unwrap_or(r_ty);
      if is_fs_path_type(r_clean.as_ref()) {
        match method.trim_start_matches('.').trim_start_matches(':') {
          "read-text" | "read-bytes" => {
            require_wasi_wait_capability(owner, "FsPath .read-text", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read = true;
            } else {
              plan.uses_preview1_fs_read = true;
              plan.needs_utf8_validator = true;
            }
          }
          "write-text!" | "write-bytes!" => {
            require_wasi_wait_capability(owner, "FsPath .write-text!", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_write = true;
            } else {
              plan.uses_preview1_fs_write = true;
            }
          }
          "read-dir" | "walk-dir" => {
            require_wasi_wait_capability(owner, "&fs-read-dir", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read_dir = true;
            } else {
              plan.uses_preview1_fs_read_dir = true;
              plan.needs_utf8_validator = true;
            }
          }
          "to-string" => {
            plan.fs_path_layout = ensure_struct_layout(registry, None, r_clean.as_ref());
          }
          _ => {}
        }
      }
    }
    PerceusExprKind::TraitCall {
      trait_ref,
      method,
      receiver,
      args,
      ..
    } => {
      scan_expr_wasi_usage(owner, trait_ref, options, plan, registry, local_types)?;
      scan_expr_wasi_usage(owner, receiver, options, plan, registry, local_types)?;
      for arg in args {
        scan_expr_wasi_usage(owner, arg, options, plan, registry, local_types)?;
      }
      let r_ty = resolve_effective_expr_type(receiver, local_types);
      let r_clean = unwrap_schema_alias(r_ty.as_ref()).unwrap_or(r_ty);
      if is_fs_path_type(r_clean.as_ref()) {
        match method.ref_str().trim_start_matches('.').trim_start_matches(':') {
          "read-text" | "read-bytes" => {
            require_wasi_wait_capability(owner, "FsPath .read-text", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read = true;
            } else {
              plan.uses_preview1_fs_read = true;
              plan.needs_utf8_validator = true;
            }
          }
          "write-text!" | "write-bytes!" => {
            require_wasi_wait_capability(owner, "FsPath .write-text!", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_write = true;
            } else {
              plan.uses_preview1_fs_write = true;
            }
          }
          "read-dir" | "walk-dir" => {
            require_wasi_wait_capability(owner, "&fs-read-dir", options)?;
            if options.boundary == WasmBoundary::Component {
              plan.uses_fs_read_dir = true;
            } else {
              plan.uses_preview1_fs_read_dir = true;
              plan.needs_utf8_validator = true;
            }
          }
          "to-string" => {
            plan.fs_path_layout = ensure_struct_layout(registry, None, r_clean.as_ref());
          }
          _ => {}
        }
      }
    }
    PerceusExprKind::StructConstruct { fields, .. } => {
      for (_, fv) in fields {
        scan_expr_wasi_usage(owner, fv, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::StructFieldGet { target, .. } => {
      scan_expr_wasi_usage(owner, target, options, plan, registry, local_types)?;
    }
    PerceusExprKind::StructFieldUpdate { target, updates } => {
      scan_expr_wasi_usage(owner, target, options, plan, registry, local_types)?;
      for u in updates {
        scan_expr_wasi_usage(owner, &u.value, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::ReuseAlloc { kind, .. } => match kind {
      calcit_core::perceus_rc::ReuseAllocKind::StructUpdate { updates } => {
        for u in updates {
          scan_expr_wasi_usage(owner, &u.value, options, plan, registry, local_types)?;
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          scan_expr_wasi_usage(owner, v, options, plan, registry, local_types)?;
        }
      }
      calcit_core::perceus_rc::ReuseAllocKind::EnumConstruct { payloads, .. } => {
        for p in payloads {
          scan_expr_wasi_usage(owner, p, options, plan, registry, local_types)?;
        }
      }
    },
    PerceusExprKind::AnyBox { value, .. } | PerceusExprKind::DynBox { value, .. } => {
      scan_expr_wasi_usage(owner, value, options, plan, registry, local_types)?;
    }
    PerceusExprKind::AnyDowncast { boxed, .. } => {
      scan_expr_wasi_usage(owner, boxed, options, plan, registry, local_types)?;
    }
    PerceusExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        scan_expr_wasi_usage(owner, p, options, plan, registry, local_types)?;
      }
    }
    PerceusExprKind::Match { scrutinee, enum_def, arms } => {
      let scrut_eff = resolve_effective_expr_type(scrutinee, local_types);
      scan_expr_wasi_usage(owner, scrutinee, options, plan, registry, local_types)?;
      for arm in arms {
        let mut bound = Vec::new();
        if let calcit_core::perceus_rc::PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } = &arm.pattern
        {
          for (j, b) in bindings.iter().enumerate() {
            let b_ty =
              crate::perceus_codegen::resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_eff.as_ref(), tag, *variant_index, j)
                .unwrap_or_else(|| b.ty.clone());
            let key = b.local();
            local_types.entry(key.clone()).or_default().push(b_ty);
            bound.push(key);
          }
        }
        scan_expr_wasi_usage(owner, &arm.body, options, plan, registry, local_types)?;
        for key in bound {
          if let Some(st) = local_types.get_mut(&key) {
            st.pop();
          }
        }
      }
    }
    PerceusExprKind::ResetRef { target, value } => {
      scan_expr_wasi_usage(owner, target, options, plan, registry, local_types)?;
      scan_expr_wasi_usage(owner, value, options, plan, registry, local_types)?;
    }
    _ => {}
  }
  Ok(())
}

fn is_fs_path_type(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Struct(def, _) => def.definition_ref.as_deref() == Some("calcit.core/FsPath"),
    CalcitTypeAnnotation::TypeRef(name, _) => name.trim_start_matches('\'') == "calcit.core/FsPath",
    _ => false,
  }
}

fn is_nominal_core_type(ty: &CalcitTypeAnnotation, expected_full: &str) -> bool {
  let clean = unwrap_schema_alias(ty);
  let target = clean.as_deref().unwrap_or(ty);
  match target {
    CalcitTypeAnnotation::Struct(def, _) => def.definition_ref.as_deref() == Some(expected_full),
    CalcitTypeAnnotation::Enum(def, _) => def.definition_ref().map(Arc::as_ref) == Some(expected_full),
    CalcitTypeAnnotation::TypeRef(name, _) => {
      let s = name.trim_start_matches('\'');
      s == expected_full
    }
    _ => false,
  }
}

fn collect_cabi_drop_types(ty: &CabiType, out: &mut Vec<CabiType>, seen: &mut HashSet<CabiType>) {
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

impl ComponentModulePlan {
  pub(crate) fn register_host_imports(
    &mut self,
    type_sec: &mut TypeSection,
    sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
    import_sec: &mut ImportSection,
  ) -> u32 {
    for spec in &self.host_imports {
      let sig_idx = intern_wasm_sig(type_sec, sig_cache, spec.params.clone(), spec.results.clone());
      import_sec.import(&spec.module, &spec.name, EntityType::Function(sig_idx));
    }
    self.host_imports.len() as u32
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) fn register_functions(
    &mut self,
    type_sec: &mut TypeSection,
    sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
    func_sec: &mut FunctionSection,
    mut next_idx: u32,
    user_fn_map: &HashMap<(String, String), UserFnInfo>,
    fn_entries: &[(String, String, &PerceusFn)],
    options: &PerceusWasmOptions,
  ) -> Result<u32, PerceusCodegenError> {
    let mut reg_fn = |params: Vec<ValType>, results: Vec<ValType>| -> u32 {
      let idx = next_idx;
      next_idx += 1;
      let sig = intern_wasm_sig(type_sec, sig_cache, params, results);
      func_sec.function(sig);
      idx
    };

    if self.is_component || self.needs_utf8_validator {
      self.fn_utf8_valid = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![ValType::I32]));
    }
    if !self.is_component {
      let uses_preview1_fs = self.uses_preview1_fs_read || self.uses_preview1_fs_write || self.uses_preview1_fs_read_dir;
      if self.uses_preview1_args || self.uses_preview1_env || uses_preview1_fs {
        self.fn_cabi_free = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![]));
        self.fn_cabi_realloc = Some(reg_fn(
          vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
      }
      if self.uses_preview1_args {
        self.fn_cli_get_args = Some(reg_fn(vec![], vec![ValType::I32]));
      }
      if self.uses_preview1_env {
        self.fn_cli_get_env = Some(reg_fn(vec![ValType::I32], vec![ValType::I32]));
      }
      if uses_preview1_fs {
        self.fn_preview1_open_path = Some(reg_fn(vec![ValType::I32, ValType::I32, ValType::I64], vec![ValType::I32]));
      }
      if self.uses_preview1_fs_read {
        self.fn_fs_read_text = Some(reg_fn(vec![ValType::I32], vec![ValType::I32]));
        self.fn_fs_read_bytes = Some(reg_fn(vec![ValType::I32], vec![ValType::I32]));
      }
      if self.uses_preview1_fs_write {
        self.fn_fs_write_bytes = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![ValType::I32]));
      }
      if self.uses_preview1_fs_read_dir {
        self.fn_fs_read_dir = Some(reg_fn(
          vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
      }
      return Ok(next_idx);
    }

    // Component adapters share allocation and byte-copy helpers.
    self.fn_cabi_free = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![]));
    self.fn_cabi_realloc = Some(reg_fn(
      vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
      vec![ValType::I32],
    ));
    self.fn_str_from_cabi = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![ValType::I32]));
    self.fn_buf_from_cabi = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![ValType::I32]));

    // Register recursive CABI memory drop helpers needed by `cabi_post_*` and indirect import params.
    let mut drop_order = Vec::new();
    let mut drop_seen = HashSet::new();
    for adapter in &self.export_adapters {
      if adapter.post_return_symbol.is_some()
        || (adapter.is_async && adapter.stream_consumer.is_none() && cabi_owns_memory(&adapter.result.0))
      {
        collect_cabi_drop_types(&adapter.result.0, &mut drop_order, &mut drop_seen);
      }
    }
    for adapter in self.import_adapters.values() {
      let max_flat = if adapter.is_async { 4 } else { CABI_MAX_FLAT_PARAMS };
      let flat_params_len: usize = adapter.params.iter().map(|(t, _)| cabi_flat_types(t).len()).sum();
      for (pt, _) in &adapter.params {
        if flat_params_len > max_flat
          || matches!(
            pt,
            CabiType::List(_)
              | CabiType::Tuple(_)
              | CabiType::Option(_)
              | CabiType::Result(_, _)
              | CabiType::Struct { .. }
              | CabiType::Enum { .. }
          )
        {
          collect_cabi_drop_types(pt, &mut drop_order, &mut drop_seen);
        }
      }
    }
    drop_order.sort();
    for dt in drop_order {
      let idx = reg_fn(vec![ValType::I32], vec![]);
      self.cabi_drop_fns.insert(dt, idx);
    }

    // Register WASI 0.3.1 CLI / FS helpers.
    if self.is_wasi && self.world == WasiWorld::Command {
      if self.uses_stdout {
        self.fn_cli_write_stdout = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![]));
      }
      if self.uses_stderr {
        self.fn_cli_write_stderr = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![]));
      }
      if self.uses_args {
        self.fn_cli_get_args = Some(reg_fn(vec![], vec![ValType::I32]));
      }
      if self.uses_env {
        self.fn_cli_get_env = Some(reg_fn(vec![ValType::I32], vec![ValType::I32]));
      }
      if self.uses_random {
        self.fn_wasi_random_bytes = Some(reg_fn(vec![ValType::F64, ValType::I32], vec![ValType::I32]));
      }
      if self.uses_wait {
        self.fn_wasi_wait = Some(reg_fn(vec![ValType::F64, ValType::I32], vec![ValType::I32]));
      }
      if self.uses_stdin {
        self.fn_cli_read_stdin = Some(reg_fn(vec![], vec![ValType::I32]));
      }
      if self.uses_fs_read || self.uses_fs_write || self.uses_fs_read_dir {
        self.fn_fs_route_path = Some(reg_fn(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]));
        self.fn_fs_select_preopen = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![ValType::I32]));
        self.fn_fs_open_at = Some(reg_fn(
          vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
        if self.uses_fs_read {
          self.fn_fs_read_raw = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![ValType::I32]));
          self.fn_fs_read_text = Some(reg_fn(vec![ValType::I32], vec![ValType::I32]));
          self.fn_fs_read_bytes = Some(reg_fn(vec![ValType::I32], vec![ValType::I32]));
        }
        if self.uses_fs_write {
          self.fn_fs_write_bytes = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![ValType::I32]));
        }
        if self.uses_fs_read_dir {
          self.fn_fs_read_dir = Some(reg_fn(
            vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
          ));
        }
      }

      let (entry_ns, entry_def) = options.entry.as_ref().ok_or_else(|| {
        PerceusCodegenError::new(
          "wasi:cli/run",
          "WASI Perceus command target requires an `entry` function (`(namespace, def_name)`)",
        )
      })?;
      let info = user_fn_map.get(&(entry_ns.clone(), entry_def.clone())).ok_or_else(|| {
        PerceusCodegenError::new(
          format!("{entry_ns}/{entry_def}"),
          "WASI command entry function not found in PerceusProgram",
        )
      })?;
      if !info.param_types.is_empty() {
        return Err(PerceusCodegenError::new(
          format!("{entry_ns}/{entry_def}"),
          format!(
            "E_WASM_TARGET: WASI command entry `{entry_ns}/{entry_def}` must take 0 arguments, got {}",
            info.param_types.len()
          ),
        ));
      }
      let entry_ret_is_heap = fn_entries
        .iter()
        .find(|(n, d, _)| n == entry_ns && d == entry_def)
        .is_some_and(|(_, _, pf)| classify_ownership(pf.return_ty.as_ref()).is_heap_managed());
      let is_async = self.uses_async_wasi_cli();
      let run_idx = if is_async {
        reg_fn(vec![], vec![])
      } else {
        reg_fn(vec![], vec![ValType::I32])
      };
      self.fn_wasi_cli_run = Some((run_idx, info.func_idx, entry_ret_is_heap, is_async));
    }

    // Register WASI HTTP 0.2.12 helpers & handler export.
    if self.is_wasi && self.world == WasiWorld::Http {
      self.fn_http_write_all = Some(reg_fn(
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      ));
      self.fn_http_send_plain = Some(reg_fn(
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![],
      ));
      if self.uses_stdout {
        self.fn_cli_write_stdout = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![]));
      }
      if self.uses_stderr {
        self.fn_cli_write_stderr = Some(reg_fn(vec![ValType::I32, ValType::I32], vec![]));
      }
      if self.uses_env {
        self.fn_cli_get_env = Some(reg_fn(vec![ValType::I32], vec![ValType::I32]));
      }
      if self.uses_random {
        self.fn_wasi_random_bytes = Some(reg_fn(vec![ValType::F64, ValType::I32], vec![ValType::I32]));
      }

      let (entry_ns, entry_def) = options.entry.as_ref().ok_or_else(|| {
        PerceusCodegenError::new(
          "wasi:http/incoming-handler",
          "WASI HTTP target requires an `entry` function (`(namespace, def_name)`)",
        )
      })?;
      let entry_owner = format!("{entry_ns}/{entry_def}");
      let (_, _, entry_pf) = fn_entries
        .iter()
        .find(|(n, d, _)| n == entry_ns && d == entry_def)
        .ok_or_else(|| PerceusCodegenError::new(&entry_owner, "E_WASI_HTTP_ENTRY: HTTP handler entry function was not compiled"))?;
      let _ = validate_http_entry_signature(&entry_owner, entry_pf)?;
      let info = &user_fn_map[&(entry_ns.clone(), entry_def.clone())];
      let handle_idx = reg_fn(vec![ValType::I32, ValType::I32], vec![]);
      self.fn_http_handle = Some((handle_idx, info.func_idx));
    }

    // Register Canonical ABI `defwasm-export` adapters + `cabi_post_*` / stream `[step, entry, callback]`.
    for i in 0..self.export_adapters.len() {
      if self.export_adapters[i].stream_consumer.is_some() {
        let step_idx = reg_fn(vec![ValType::I32, ValType::I32], vec![ValType::I32]);
        let entry_idx = reg_fn(vec![ValType::I32], vec![ValType::I32]);
        let cb_idx = reg_fn(vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
        self.export_adapters[i].adapter_func_idx = entry_idx;
        let sc = self.export_adapters[i].stream_consumer.as_mut().expect("stream consumer");
        sc.step_func_idx = step_idx;
        sc.callback_func_idx = cb_idx;
      } else {
        let (wasm_params, wasm_results) = cabi_export_wasm_sig(&self.export_adapters[i]);
        let adapter_idx = reg_fn(wasm_params, wasm_results.clone());
        self.export_adapters[i].adapter_func_idx = adapter_idx;
        if self.export_adapters[i].post_return_symbol.is_some() {
          let post_idx = reg_fn(wasm_results, vec![]);
          self.export_adapters[i].post_return_func_idx = Some(post_idx);
        }
      }
    }

    Ok(next_idx)
  }

  pub(crate) fn emit_functions(
    &self,
    env: &CompileEnv<'_>,
    type_sec: &mut TypeSection,
    sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
    code_sec: &mut CodeSection,
    _options: &PerceusWasmOptions,
  ) -> Result<(), PerceusCodegenError> {
    if self.fn_utf8_valid.is_some() {
      code_sec.function(&build_utf8_valid_fn());
    }
    if !self.is_component {
      let uses_preview1_fs = self.uses_preview1_fs_read || self.uses_preview1_fs_write || self.uses_preview1_fs_read_dir;
      if self.uses_preview1_args || self.uses_preview1_env || uses_preview1_fs {
        code_sec.function(&build_cabi_free_fn(env.import_offset));
        code_sec.function(&build_cabi_realloc_fn(env.import_offset, self.fn_cabi_free.expect("cabi_free")));
      }
      if self.uses_preview1_args {
        code_sec.function(&self.build_preview1_get_args_fn(env.import_offset));
      }
      if self.uses_preview1_env {
        code_sec.function(&self.build_preview1_get_env_fn(env.import_offset));
      }
      if uses_preview1_fs {
        code_sec.function(&self.build_preview1_open_path_fn());
      }
      if self.uses_preview1_fs_read {
        code_sec.function(&self.build_preview1_fs_read_fn(env, true));
        code_sec.function(&self.build_preview1_fs_read_fn(env, false));
      }
      if self.uses_preview1_fs_write {
        code_sec.function(&self.build_preview1_fs_write_fn(env));
      }
      if self.uses_preview1_fs_read_dir {
        code_sec.function(&self.build_preview1_fs_read_dir_fn(env));
      }
      return Ok(());
    }

    code_sec.function(&build_cabi_free_fn(env.import_offset));
    code_sec.function(&build_cabi_realloc_fn(env.import_offset, self.fn_cabi_free.expect("cabi_free")));
    code_sec.function(&build_copy_bytes_to_perceus_fn(env.import_offset, DESC_STRING));
    code_sec.function(&build_copy_bytes_to_perceus_fn(env.import_offset, DESC_BUFFER));

    for dt in self.cabi_drop_fns.keys() {
      code_sec.function(&build_cabi_drop_mem_fn(
        dt,
        self.fn_cabi_free.expect("cabi_free"),
        &self.cabi_drop_fns,
      ));
    }

    if self.is_wasi && self.world == WasiWorld::Command {
      if self.uses_stdout {
        code_sec.function(&self.build_wasi_03_stdio_write_fn("stdout"));
      }
      if self.uses_stderr {
        code_sec.function(&self.build_wasi_03_stdio_write_fn("stderr"));
      }
      if self.uses_args {
        code_sec.function(&self.build_wasi_03_get_args_fn(env.import_offset));
      }
      if self.uses_env {
        code_sec.function(&self.build_wasi_get_env_fn(env.import_offset, "wasi:cli/environment@0.3.1"));
      }
      if self.uses_random {
        code_sec.function(&self.build_wasi_random_bytes_fn(env.import_offset, "wasi:random/random@0.3.1"));
      }
      if self.uses_wait {
        code_sec.function(&self.build_wasi_03_wait_fn(env.import_offset));
      }
      if self.uses_stdin {
        code_sec.function(&self.build_wasi_03_read_stdin_fn(env));
      }
      if self.uses_fs_read || self.uses_fs_write || self.uses_fs_read_dir {
        code_sec.function(&build_wasi_03_route_path_fn());
        code_sec.function(&self.build_wasi_03_select_preopen_fn());
        code_sec.function(&self.build_wasi_03_open_at_fn());
        if self.uses_fs_read {
          code_sec.function(&self.build_wasi_03_fs_read_raw_fn());
          code_sec.function(&self.build_wasi_03_fs_read_result_fn(env, true));
          code_sec.function(&self.build_wasi_03_fs_read_result_fn(env, false));
        }
        if self.uses_fs_write {
          code_sec.function(&self.build_wasi_03_fs_write_fn(env));
        }
        if self.uses_fs_read_dir {
          code_sec.function(&self.build_wasi_03_fs_read_dir_fn(env));
        }
      }
      if let Some((_, entry_func_idx, entry_ret_is_heap, is_async)) = self.fn_wasi_cli_run {
        code_sec.function(&self.build_wasi_03_cli_run_fn(
          env.import_offset,
          env.init_globals_func_idx,
          entry_func_idx,
          entry_ret_is_heap,
          is_async,
        ));
      }
    }

    if self.is_wasi && self.world == WasiWorld::Http {
      code_sec.function(&self.build_http_write_all_fn());
      code_sec.function(&self.build_http_send_plain_fn(env));
      if self.uses_stdout {
        code_sec.function(&self.build_http_02_stdio_write_fn("stdout"));
      }
      if self.uses_stderr {
        code_sec.function(&self.build_http_02_stdio_write_fn("stderr"));
      }
      if self.uses_env {
        code_sec.function(&self.build_wasi_get_env_fn(env.import_offset, "wasi:cli/environment@0.2.12"));
      }
      if self.uses_random {
        code_sec.function(&self.build_wasi_random_bytes_fn(env.import_offset, "wasi:random/random@0.2.12"));
      }
      if let Some((_, entry_func_idx)) = self.fn_http_handle {
        code_sec.function(&self.build_http_incoming_handler_fn(env, entry_func_idx));
      }
    }

    for adapter in &self.export_adapters {
      if adapter.stream_consumer.is_some() {
        let [step_fn, entry_fn, cb_fn] = self.build_cabi_stream_export_fns(adapter, env);
        code_sec.function(&step_fn);
        code_sec.function(&entry_fn);
        code_sec.function(&cb_fn);
      } else {
        let adapter_fn = self.build_cabi_export_adapter_fn(adapter, env, type_sec, sig_cache)?;
        code_sec.function(&adapter_fn);
        if adapter.post_return_func_idx.is_some() {
          code_sec.function(&self.build_cabi_post_return_fn(adapter));
        }
      }
    }

    Ok(())
  }

  pub(crate) fn emit_exports(&self, export_sec: &mut ExportSection, exported_names: &mut HashSet<String>) {
    if !self.is_component {
      return;
    }
    if let Some(realloc_idx) = self.fn_cabi_realloc
      && exported_names.insert("cabi_realloc".to_owned())
    {
      export_sec.export("cabi_realloc", ExportKind::Func, realloc_idx);
    }
    if let Some((run_idx, _, _, is_async)) = self.fn_wasi_cli_run {
      let sym = if is_async {
        "[async-lift-stackful]wasi:cli/run@0.3.1#run"
      } else {
        "wasi:cli/run@0.3.1#run"
      };
      if exported_names.insert(sym.to_owned()) {
        export_sec.export(sym, ExportKind::Func, run_idx);
      }
    }
    if let Some((handle_idx, _)) = self.fn_http_handle {
      let sym = "wasi:http/incoming-handler@0.2.12#handle";
      if exported_names.insert(sym.to_owned()) {
        export_sec.export(sym, ExportKind::Func, handle_idx);
      }
    }
    for adapter in &self.export_adapters {
      if exported_names.insert(adapter.emitted_symbol.clone()) {
        export_sec.export(&adapter.emitted_symbol, ExportKind::Func, adapter.adapter_func_idx);
      }
      if let Some(sc) = &adapter.stream_consumer
        && exported_names.insert(sc.callback_symbol.clone())
      {
        export_sec.export(&sc.callback_symbol, ExportKind::Func, sc.callback_func_idx);
      }
      if let (Some(post_sym), Some(post_idx)) = (&adapter.post_return_symbol, adapter.post_return_func_idx)
        && exported_names.insert(post_sym.clone())
      {
        export_sec.export(post_sym, ExportKind::Func, post_idx);
      }
    }
  }
}

fn validate_http_entry_signature(owner: &str, pf: &PerceusFn) -> Result<bool, PerceusCodegenError> {
  let is_streaming = if pf.rest_param.is_none()
    && pf.params.len() == 1
    && is_nominal_core_type(pf.params[0].ty.as_ref(), "calcit.core/HttpRequest")
  {
    false
  } else if pf.rest_param.is_none()
    && pf.params.len() == 2
    && is_nominal_core_type(pf.params[0].ty.as_ref(), "calcit.core/HttpRequest")
    && is_nominal_core_type(pf.params[1].ty.as_ref(), "calcit.core/ReadableByteStream")
  {
    true
  } else {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_HTTP_ENTRY: `{owner}` parameter schema must be `HttpRequest` or `(HttpRequest, ReadableByteStream)` returning `Result HttpResponse String`"
      ),
    ));
  };
  let ret_clean = unwrap_schema_alias(pf.return_ty.as_ref()).unwrap_or_else(|| pf.return_ty.clone());
  let args = extract_applied_type_args(ret_clean.as_ref());
  let is_res = is_nominal_core_type(ret_clean.as_ref(), "calcit.core/Result")
    && args.len() == 2
    && is_nominal_core_type(args[0].as_ref(), "calcit.core/HttpResponse")
    && matches!(
      unwrap_schema_alias(args[1].as_ref()).as_deref().unwrap_or_else(|| args[1].as_ref()),
      CalcitTypeAnnotation::String
    );
  if !is_res {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_ENTRY: `{owner}` return schema must be `Result HttpResponse String`"),
    ));
  }
  Ok(is_streaming)
}

pub(crate) fn package_perceus_component(
  bytes: Vec<u8>,
  options: &PerceusWasmOptions,
  plan: &ComponentModulePlan,
) -> Result<Vec<u8>, PerceusCodegenError> {
  if !options.wasi {
    // Generic `calcit wasm --boundary component --perceus` emits the Canonical ABI core module.
    return Ok(bytes);
  }
  match options.world {
    WasiWorld::Command => calcit_bindgen::package_wasi_command(&bytes).map_err(|e| PerceusCodegenError::new("package_wasi_command", e)),
    WasiWorld::Http => {
      let has_non_upstream_custom_imports = plan.import_adapters.values().any(|a| a.module != crate::http_outgoing::MODULE);
      crate::http_outgoing::package_wasi_http_component(bytes, has_non_upstream_custom_imports)
        .map_err(|e| PerceusCodegenError::new("package_wasi_http_component", e))
    }
    WasiWorld::Realtime => {
      crate::realtime_server::package_realtime_component(bytes).map_err(|e| PerceusCodegenError::new("package_wasi_realtime", e))
    }
  }
}

// ---------------------------------------------------------------------------
// Local Builder Helper for Standalone Runtime Functions
// ---------------------------------------------------------------------------

struct RawFnBuilder {
  param_count: u32,
  locals: Vec<ValType>,
  instrs: Vec<Instruction<'static>>,
}

impl RawFnBuilder {
  fn new(param_count: u32) -> Self {
    Self {
      param_count,
      locals: Vec::new(),
      instrs: Vec::new(),
    }
  }

  fn i32(&mut self) -> u32 {
    let idx = self.param_count + self.locals.len() as u32;
    self.locals.push(ValType::I32);
    idx
  }

  fn i64(&mut self) -> u32 {
    let idx = self.param_count + self.locals.len() as u32;
    self.locals.push(ValType::I64);
    idx
  }

  fn f64(&mut self) -> u32 {
    let idx = self.param_count + self.locals.len() as u32;
    self.locals.push(ValType::F64);
    idx
  }

  fn local(&mut self, vt: ValType) -> u32 {
    let idx = self.param_count + self.locals.len() as u32;
    self.locals.push(vt);
    idx
  }

  fn emit(&mut self, i: Instruction<'static>) {
    self.instrs.push(i);
  }

  fn extend(&mut self, items: impl IntoIterator<Item = Instruction<'static>>) {
    self.instrs.extend(items);
  }

  fn finish(self) -> Function {
    let mut grouped: Vec<(u32, ValType)> = Vec::new();
    for vt in self.locals {
      if let Some((cnt, prev)) = grouped.last_mut()
        && *prev == vt
      {
        *cnt += 1;
      } else {
        grouped.push((1, vt));
      }
    }
    let mut f = Function::new(grouped);
    for instr in &self.instrs {
      f.instruction(instr);
    }
    f.instruction(&Instruction::End);
    f
  }
}

// ---------------------------------------------------------------------------
// Unified `cabi_realloc` + `$cabi_free` + UTF-8 + Byte Copy Helpers
// ---------------------------------------------------------------------------

/// `$cabi_free(ptr: i32, size: i32) -> ()`:
/// Reclaims a Canonical ABI buffer back to Perceus `FN_FREE`, decrementing `$live_allocs`
/// and returning the block to the small (`< 1024`) or coalescing large (`>= 1024`) free list.
fn build_cabi_free_fn(import_offset: u32) -> Function {
  let mut b = RawFnBuilder::new(2);
  let word = b.i32();
  let hdr_ptr = b.i32();

  b.extend([
    Instruction::LocalGet(0),
    Instruction::I32Const(HEAP_BASE),
    Instruction::I32LtU,
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32LeS,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(8),
    Instruction::I32Sub,
    Instruction::I32Load(mem_i32(0)),
    Instruction::LocalTee(word),
    Instruction::I32Const(0),
    Instruction::I32LtS,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(0),
    Instruction::LocalGet(word),
    Instruction::I32Add,
    Instruction::Else,
    Instruction::LocalGet(0),
    Instruction::I32Const(8),
    Instruction::I32Sub,
    Instruction::End,
    Instruction::LocalSet(hdr_ptr),
    Instruction::LocalGet(hdr_ptr),
    Instruction::Call(import_offset + FN_FREE),
  ]);
  b.finish()
}

/// `cabi_realloc(old_ptr: i32, old_size: i32, align: i32, new_size: i32) -> i32`:
/// Component Model Canonical ABI allocator backed directly by Perceus `FN_ALLOC` / `$cabi_free`.
///
/// Layout:
/// - `align <= 8`: `hdr_ptr = FN_ALLOC(((8 + max(new_size, 8)) + 7) & !7)`,
///   `hdr_ptr[0] = 1`, `hdr_ptr[4] = size_tag << 16`, `user_ptr = hdr_ptr + 8`.
/// - `align > 8`: over-allocates by `align - 1`, aligns `user_ptr` up to `align`, and if
///   `user_ptr > hdr_ptr + 8`, writes negative delta `hdr_ptr - user_ptr` (`< 0`) at `user_ptr - 8`.
fn build_cabi_realloc_fn(import_offset: u32, cabi_free_idx: u32) -> Function {
  // params: 0 = old_ptr, 1 = old_size, 2 = align, 3 = new_size
  let mut b = RawFnBuilder::new(4);
  let payload = b.i32();
  let total_bytes = b.i32();
  let hdr_ptr = b.i32();
  let size_tag = b.i32();
  let user_ptr = b.i32();
  let copy_len = b.i32();

  // Validate align > 0 && power-of-two && old_size >= 0 && new_size >= 0.
  b.extend([
    Instruction::LocalGet(2),
    Instruction::I32Const(0),
    Instruction::I32LeS,
    Instruction::LocalGet(2),
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32And,
    Instruction::I32Const(0),
    Instruction::I32Ne,
    Instruction::I32Or,
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32LtS,
    Instruction::I32Or,
    Instruction::LocalGet(3),
    Instruction::I32Const(0),
    Instruction::I32LtS,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);

  // If new_size == 0: free old allocation if any and return well-aligned sentinel `align`.
  b.extend([
    Instruction::LocalGet(3),
    Instruction::I32Eqz,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(0),
    Instruction::I32Const(0),
    Instruction::I32Ne,
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32GtS,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(0),
    Instruction::LocalGet(1),
    Instruction::Call(cabi_free_idx),
    Instruction::End,
    Instruction::LocalGet(2),
    Instruction::Return,
    Instruction::End,
  ]);

  // payload = max(new_size, 8)
  b.extend([
    Instruction::LocalGet(3),
    Instruction::I32Const(8),
    Instruction::I32LtS,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::I32Const(8),
    Instruction::Else,
    Instruction::LocalGet(3),
    Instruction::End,
    Instruction::LocalSet(payload),
  ]);

  // Compute total_bytes (checked against i32 overflow).
  b.extend([
    Instruction::LocalGet(2),
    Instruction::I32Const(8),
    Instruction::I32LeU,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(payload),
    Instruction::I32Const(8 + 7),
    Instruction::I32Add,
    Instruction::I32Const(!7),
    Instruction::I32And,
    Instruction::Else,
    Instruction::LocalGet(payload),
    Instruction::LocalGet(2),
    Instruction::I32Add,
    Instruction::I32Const(8 - 1 + 7),
    Instruction::I32Add,
    Instruction::I32Const(!7),
    Instruction::I32And,
    Instruction::End,
    Instruction::LocalTee(total_bytes),
    Instruction::LocalGet(payload),
    Instruction::I32LtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);

  // hdr_ptr = FN_ALLOC(total_bytes)
  b.extend([
    Instruction::LocalGet(total_bytes),
    Instruction::Call(import_offset + FN_ALLOC),
    Instruction::LocalSet(hdr_ptr),
    Instruction::LocalGet(total_bytes),
    Instruction::I32Const(FREE_LIST_MAX_BYTES),
    Instruction::I32LtU,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(total_bytes),
    Instruction::Else,
    Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
    Instruction::End,
    Instruction::LocalSet(size_tag),
    Instruction::LocalGet(hdr_ptr),
    Instruction::I32Const(1),
    Instruction::I32Store(mem_i32(0)),
    Instruction::LocalGet(hdr_ptr),
    Instruction::LocalGet(size_tag),
    Instruction::I32Const(16),
    Instruction::I32Shl,
    Instruction::I32Store(mem_i32(4)),
  ]);

  // Compute user_ptr and record back-offset if align > 8 shifted past hdr_ptr + 8.
  b.extend([
    Instruction::LocalGet(2),
    Instruction::I32Const(8),
    Instruction::I32LeU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(hdr_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalSet(user_ptr),
    Instruction::Else,
    Instruction::LocalGet(hdr_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32Add,
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32Const(-1),
    Instruction::I32Xor,
    Instruction::I32And,
    Instruction::LocalTee(user_ptr),
    Instruction::LocalGet(hdr_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(user_ptr),
    Instruction::I32Const(8),
    Instruction::I32Sub,
    Instruction::LocalGet(hdr_ptr),
    Instruction::LocalGet(user_ptr),
    Instruction::I32Sub,
    Instruction::I32Store(mem_i32(0)),
    Instruction::End,
    Instruction::End,
  ]);

  // Copy old bytes and free old block when resizing.
  b.extend([
    Instruction::LocalGet(0),
    Instruction::I32Const(0),
    Instruction::I32Ne,
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32GtS,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(1),
    Instruction::LocalGet(3),
    Instruction::I32LtU,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(1),
    Instruction::Else,
    Instruction::LocalGet(3),
    Instruction::End,
    Instruction::LocalSet(copy_len),
    Instruction::LocalGet(user_ptr),
    Instruction::LocalGet(0),
    Instruction::LocalGet(copy_len),
    Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
    Instruction::LocalGet(0),
    Instruction::LocalGet(1),
    Instruction::Call(cabi_free_idx),
    Instruction::End,
    Instruction::LocalGet(user_ptr),
  ]);
  b.finish()
}

/// `$utf8_valid(ptr: i32, len: i32) -> i32` (`1` = valid RFC 3629 UTF-8, `0` = invalid).
fn build_utf8_valid_fn() -> Function {
  let mut b = RawFnBuilder::new(2);
  let i = b.i32();
  let b0 = b.i32();
  let b1 = b.i32();
  let b2 = b.i32();
  let b3 = b.i32();

  b.extend([
    Instruction::I32Const(0),
    Instruction::LocalSet(i),
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalTee(b0),
    Instruction::I32Const(0x80),
    Instruction::I32LtU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(i),
    Instruction::Br(1),
    Instruction::End,
  ]);

  // 2-byte: 0xC2..=0xDF, b1 in 0x80..=0xBF
  b.extend([
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xC2),
    Instruction::I32GeU,
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xDF),
    Instruction::I32LeU,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(1)),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(i),
    Instruction::I32Const(2),
    Instruction::I32Add,
    Instruction::LocalSet(i),
    Instruction::Br(1),
    Instruction::End,
  ]);

  // 3-byte: 0xE0..=0xEF
  b.extend([
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xE0),
    Instruction::I32GeU,
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xEF),
    Instruction::I32LeU,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::I32Const(2),
    Instruction::I32Add,
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(1)),
    Instruction::LocalSet(b1),
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(2)),
    Instruction::LocalSet(b2),
    Instruction::LocalGet(b1),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::LocalGet(b2),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::I32Or,
    // Overlong E0 80..9F
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xE0),
    Instruction::I32Eq,
    Instruction::LocalGet(b1),
    Instruction::I32Const(0xA0),
    Instruction::I32LtU,
    Instruction::I32And,
    Instruction::I32Or,
    // UTF-16 surrogates ED A0..BF
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xED),
    Instruction::I32Eq,
    Instruction::LocalGet(b1),
    Instruction::I32Const(0xA0),
    Instruction::I32GeU,
    Instruction::I32And,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(i),
    Instruction::I32Const(3),
    Instruction::I32Add,
    Instruction::LocalSet(i),
    Instruction::Br(1),
    Instruction::End,
  ]);

  // 4-byte: 0xF0..=0xF4
  b.extend([
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xF0),
    Instruction::I32GeU,
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xF4),
    Instruction::I32LeU,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::I32Const(3),
    Instruction::I32Add,
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(1)),
    Instruction::LocalSet(b1),
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(2)),
    Instruction::LocalSet(b2),
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(3)),
    Instruction::LocalSet(b3),
    Instruction::LocalGet(b1),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::LocalGet(b2),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::I32Or,
    Instruction::LocalGet(b3),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::I32Or,
    // Overlong F0 80..8F
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xF0),
    Instruction::I32Eq,
    Instruction::LocalGet(b1),
    Instruction::I32Const(0x90),
    Instruction::I32LtU,
    Instruction::I32And,
    Instruction::I32Or,
    // > U+10FFFF: F4 90..BF
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xF4),
    Instruction::I32Eq,
    Instruction::LocalGet(b1),
    Instruction::I32Const(0x90),
    Instruction::I32GeU,
    Instruction::I32And,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(i),
    Instruction::I32Const(4),
    Instruction::I32Add,
    Instruction::LocalSet(i),
    Instruction::Br(1),
    Instruction::End,
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::End,
    Instruction::I32Const(1),
  ]);
  b.finish()
}

/// `$copy_bytes_to_perceus(src_ptr: i32, byte_len: i32) -> perceus_ptr: i32` for `DESC_STRING` or `DESC_BUFFER`.
fn build_copy_bytes_to_perceus_fn(import_offset: u32, desc_id: i32) -> Function {
  let mut b = RawFnBuilder::new(2);
  let aligned = b.i32();
  let size_tag = b.i32();
  let out = b.i32();

  b.extend([
    Instruction::LocalGet(1),
    Instruction::I32Const(12 + 7),
    Instruction::I32Add,
    Instruction::I32Const(!7),
    Instruction::I32And,
    Instruction::LocalTee(aligned),
    Instruction::I32Const(MIN_ALLOC_BYTES),
    Instruction::I32LtU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(MIN_ALLOC_BYTES),
    Instruction::LocalSet(aligned),
    Instruction::End,
    Instruction::LocalGet(aligned),
    Instruction::I32Const(FREE_LIST_MAX_BYTES),
    Instruction::I32LtU,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(aligned),
    Instruction::Else,
    Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
    Instruction::End,
    Instruction::LocalSet(size_tag),
    Instruction::LocalGet(aligned),
    Instruction::Call(import_offset + FN_ALLOC),
    Instruction::LocalTee(out),
    Instruction::I32Const(1),
    Instruction::I32Store(mem_i32(0)),
    Instruction::LocalGet(out),
    Instruction::LocalGet(size_tag),
    Instruction::I32Const(16),
    Instruction::I32Shl,
    Instruction::I32Const(desc_id),
    Instruction::I32Or,
    Instruction::I32Store(mem_i32(4)),
    Instruction::LocalGet(out),
    Instruction::LocalGet(1),
    Instruction::I32Store(mem_i32(8)),
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(out),
    Instruction::I32Const(12),
    Instruction::I32Add,
    Instruction::LocalGet(0),
    Instruction::LocalGet(1),
    Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
    Instruction::End,
    Instruction::LocalGet(out),
  ]);
  b.finish()
}

// ---------------------------------------------------------------------------
// Recursive CABI Memory Drop (`cabi_post_*` & Indirect Import Scratch)
// ---------------------------------------------------------------------------

fn build_cabi_drop_mem_fn(ty: &CabiType, cabi_free_idx: u32, drop_fns: &BTreeMap<CabiType, u32>) -> Function {
  // param 0: addr_of_cabi_value (i32)
  let mut b = RawFnBuilder::new(1);
  match ty {
    CabiType::String | CabiType::Buffer => {
      let ptr = b.i32();
      let len = b.i32();
      b.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalSet(ptr),
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(len),
        Instruction::LocalGet(ptr),
        Instruction::I32Const(0),
        Instruction::I32Ne,
        Instruction::LocalGet(len),
        Instruction::I32Const(0),
        Instruction::I32GtU,
        Instruction::I32And,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(ptr),
        Instruction::LocalGet(len),
        Instruction::Call(cabi_free_idx),
        Instruction::End,
      ]);
    }
    CabiType::List(elem_ty) => {
      let ptr = b.i32();
      let len = b.i32();
      let idx = b.i32();
      let elem_layout = cabi_memory_layout(elem_ty);
      b.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalSet(ptr),
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(len),
      ]);
      if let Some(&elem_drop) = drop_fns.get(elem_ty.as_ref()) {
        b.extend([
          Instruction::I32Const(0),
          Instruction::LocalSet(idx),
          Instruction::Block(BlockType::Empty),
          Instruction::Loop(BlockType::Empty),
          Instruction::LocalGet(idx),
          Instruction::LocalGet(len),
          Instruction::I32GeU,
          Instruction::BrIf(1),
          Instruction::LocalGet(ptr),
          Instruction::LocalGet(idx),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::Call(elem_drop),
          Instruction::LocalGet(idx),
          Instruction::I32Const(1),
          Instruction::I32Add,
          Instruction::LocalSet(idx),
          Instruction::Br(0),
          Instruction::End,
          Instruction::End,
        ]);
      }
      if elem_layout.size > 0 {
        b.extend([
          Instruction::LocalGet(ptr),
          Instruction::I32Const(0),
          Instruction::I32Ne,
          Instruction::LocalGet(len),
          Instruction::I32Const(0),
          Instruction::I32GtU,
          Instruction::I32And,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(ptr),
          Instruction::LocalGet(len),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::Call(cabi_free_idx),
          Instruction::End,
        ]);
      }
    }
    CabiType::Tuple(items) => {
      let (_, offsets) = cabi_fields_layout(items.iter());
      for (item_ty, off) in items.iter().zip(offsets) {
        if let Some(&d_idx) = drop_fns.get(item_ty) {
          b.extend([
            Instruction::LocalGet(0),
            Instruction::I32Const(off),
            Instruction::I32Add,
            Instruction::Call(d_idx),
          ]);
        }
      }
    }
    CabiType::Struct { wit_fields, .. } => {
      let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
      for ((_, ft), off) in wit_fields.iter().zip(offsets) {
        if let Some(&d_idx) = drop_fns.get(ft) {
          b.extend([
            Instruction::LocalGet(0),
            Instruction::I32Const(off),
            Instruction::I32Add,
            Instruction::Call(d_idx),
          ]);
        }
      }
    }
    CabiType::Option(inner) => {
      let cases = [vec![], vec![(**inner).clone()]];
      let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
      if let Some(&d_idx) = drop_fns.get(inner.as_ref()) {
        b.extend([
          Instruction::LocalGet(0),
          Instruction::I32Load8U(mem_u8(0)),
          Instruction::I32Const(1),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(0),
          Instruction::I32Const(payload_off),
          Instruction::I32Add,
          Instruction::Call(d_idx),
          Instruction::End,
        ]);
      }
    }
    CabiType::Result(ok, err) => {
      let cases = [vec![(**ok).clone()], vec![(**err).clone()]];
      let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
      let disc = b.i32();
      b.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load8U(mem_u8(0)),
        Instruction::LocalSet(disc),
      ]);
      if let Some(&ok_d) = drop_fns.get(ok.as_ref()) {
        b.extend([
          Instruction::LocalGet(disc),
          Instruction::I32Eqz,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(0),
          Instruction::I32Const(payload_off),
          Instruction::I32Add,
          Instruction::Call(ok_d),
          Instruction::End,
        ]);
      }
      if let Some(&err_d) = drop_fns.get(err.as_ref()) {
        b.extend([
          Instruction::LocalGet(disc),
          Instruction::I32Const(1),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(0),
          Instruction::I32Const(payload_off),
          Instruction::I32Add,
          Instruction::Call(err_d),
          Instruction::End,
        ]);
      }
    }
    CabiType::Enum { wit_variants, .. } => {
      let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
      let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(&cases);
      let disc_sz = cabi_enum_discrim_size(wit_variants.len());
      let disc = b.i32();
      b.emit(Instruction::LocalGet(0));
      b.emit(match disc_sz {
        1 => Instruction::I32Load8U(mem_u8(0)),
        2 => Instruction::I32Load16U(mem_i16(0)),
        _ => Instruction::I32Load(mem_i32(0)),
      });
      b.emit(Instruction::LocalSet(disc));
      for (v_idx, ((_, payloads), (_, p_offsets))) in wit_variants.iter().zip(payloads_layout).enumerate() {
        if payloads.iter().any(|pt| drop_fns.contains_key(pt)) {
          b.extend([
            Instruction::LocalGet(disc),
            Instruction::I32Const(v_idx as i32),
            Instruction::I32Eq,
            Instruction::If(BlockType::Empty),
          ]);
          for (pt, off) in payloads.iter().zip(p_offsets) {
            if let Some(&d_idx) = drop_fns.get(pt) {
              b.extend([
                Instruction::LocalGet(0),
                Instruction::I32Const(payload_off + off),
                Instruction::I32Add,
                Instruction::Call(d_idx),
              ]);
            }
          }
          b.emit(Instruction::End);
        }
      }
    }
    _ => {}
  }
  b.finish()
}

// ---------------------------------------------------------------------------
// WASI 0.3.1 `wasi:cli/command@0.3.1` & `wasi:filesystem@0.3.1` Runtime Helpers
// ---------------------------------------------------------------------------

impl ComponentModulePlan {
  /// Write `(ptr, len)` to WASI 0.3.1 `wasi:cli/{stdout,stderr}@0.3.1`.
  fn build_wasi_03_stdio_write_fn(&self, iface: &str) -> Function {
    let m = format!("wasi:cli/{iface}@0.3.1");
    let new_idx = self.imp(&m, "[stream-new-0]write-via-stream");
    let output_idx = self.imp(&m, "write-via-stream");
    let write_idx = self.imp(&m, "[stream-write-0]write-via-stream");
    let drop_writer_idx = self.imp(&m, "[stream-drop-writable-0]write-via-stream");
    let read_future_idx = self.imp(&m, "[future-read-1]write-via-stream");
    let drop_future_idx = self.imp(&m, "[future-drop-readable-1]write-via-stream");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    // params: 0 = ptr (i32), 1 = len (i32)
    let mut b = RawFnBuilder::new(2);
    let pair = b.i64();
    let writer = b.i32();
    let future = b.i32();
    let offset = b.i32();
    let remaining = b.i32();
    let count = b.i32();
    let result = b.i32();
    let completion = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalSet(offset),
      Instruction::LocalGet(1),
      Instruction::LocalSet(remaining),
      Instruction::Call(new_idx),
      Instruction::LocalSet(pair),
      Instruction::LocalGet(pair),
      Instruction::I32WrapI64,
      Instruction::Call(output_idx),
      Instruction::LocalSet(future),
      Instruction::LocalGet(pair),
      Instruction::I64Const(32),
      Instruction::I64ShrU,
      Instruction::I32WrapI64,
      Instruction::LocalSet(writer),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(remaining),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(writer),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(remaining),
      Instruction::I32Const(1 << 28),
      Instruction::I32GtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(1 << 28),
      Instruction::Else,
      Instruction::LocalGet(remaining),
      Instruction::End,
      Instruction::Call(write_idx),
      Instruction::LocalTee(result),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(result),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(count),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(count),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::LocalGet(remaining),
      Instruction::LocalGet(count),
      Instruction::I32Sub,
      Instruction::LocalSet(remaining),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(writer),
      Instruction::Call(drop_writer_idx),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(completion),
      Instruction::LocalGet(future),
      Instruction::LocalGet(completion),
      Instruction::Call(read_future_idx),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(completion),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(completion),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(future),
      Instruction::Call(drop_future_idx),
    ]);
    b.finish()
  }

  /// Write `(ptr, len)` to WASI 0.2.12 `wasi:cli/{stdout,stderr}@0.2.12` (used in `--world http`).
  fn build_http_02_stdio_write_fn(&self, iface: &str) -> Function {
    let get_stream = self.imp(&format!("wasi:cli/{iface}@0.2.12"), &format!("get-{iface}"));
    let drop_stream = self.imp("wasi:io/streams@0.2.12", "[resource-drop]output-stream");
    let write_all = self.fn_http_write_all.expect("http_write_all");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    let mut b = RawFnBuilder::new(2);
    let stream = b.i32();
    let retptr = b.i32();
    let err = b.i32();
    b.extend([
      Instruction::Call(get_stream),
      Instruction::LocalSet(stream),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(16),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(retptr),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(0),
      Instruction::LocalGet(1),
      Instruction::LocalGet(retptr),
      Instruction::Call(write_all),
      Instruction::LocalSet(err),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(16),
      Instruction::Call(free_idx),
      Instruction::LocalGet(stream),
      Instruction::Call(drop_stream),
      Instruction::LocalGet(err),
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
    ]);
    b.finish()
  }

  /// `get-args() -> List<String>` on WASI 0.3.1, freeing all host CABI allocations.
  fn build_wasi_03_get_args_fn(&self, import_offset: u32) -> Function {
    let get_args_idx = self.imp("wasi:cli/environment@0.3.1", "get-arguments");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");

    let mut b = RawFnBuilder::new(0);
    let retptr = b.i32();
    let entries = b.i32();
    let count = b.i32();
    let list_ptr = b.i32();
    let idx = b.i32();
    let entry = b.i32();
    let s_ptr = b.i32();
    let s_len = b.i32();
    let perceus_str = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(retptr),
      Instruction::LocalGet(retptr),
      Instruction::Call(get_args_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(entries),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(count),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      // Allocate empty Perceus List<String> (16 bytes, DESC_LIST_HEAP, count = 0).
      Instruction::I32Const(16),
      Instruction::Call(import_offset + FN_ALLOC),
      Instruction::LocalTee(list_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const((16 << 16) | DESC_LIST_HEAP),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(12)),
      Instruction::I32Const(0),
      Instruction::LocalSet(idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(idx),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(idx),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalSet(entry),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(s_ptr),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(s_len),
      Instruction::LocalGet(s_ptr),
      Instruction::LocalGet(s_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(perceus_str),
      Instruction::LocalGet(s_ptr),
      Instruction::LocalGet(s_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(DESC_LIST_HEAP),
      Instruction::Call(import_offset + FN_LIST_PREPARE_APPEND),
      Instruction::LocalTee(list_ptr),
      Instruction::LocalGet(idx),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(perceus_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entries),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(count),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(count),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(list_ptr),
    ]);
    b.finish()
  }

  /// `get-env(key_str: i32) -> Option<String>` (consumes `key_str`, frees all CABI pairs).
  fn build_wasi_get_env_fn(&self, import_offset: u32, env_module: &str) -> Function {
    let get_env_idx = self.imp(env_module, "get-environment");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");
    let opt_layout = self.opt_string_layout.as_ref().expect("Option<String> layout");
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
    let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
    let some_off = 16u64;
    let opt_hdr = opt_layout.kind_and_size;

    // param 0: key_str (Perceus DESC_STRING, consumed)
    let mut b = RawFnBuilder::new(1);
    let key_len = b.i32();
    let retptr = b.i32();
    let entries = b.i32();
    let count = b.i32();
    let idx = b.i32();
    let entry = b.i32();
    let k_ptr = b.i32();
    let k_len = b.i32();
    let v_ptr = b.i32();
    let v_len = b.i32();
    let found_str = b.i32();
    let cmp_i = b.i32();
    let eq = b.i32();
    let out_opt = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(key_len),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(retptr),
      Instruction::LocalGet(retptr),
      Instruction::Call(get_env_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(entries),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(count),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::I32Const(0),
      Instruction::LocalSet(found_str),
      Instruction::I32Const(0),
      Instruction::LocalSet(idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(idx),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(idx),
      Instruction::I32Const(16),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalSet(entry),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(k_ptr),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(k_len),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(v_ptr),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(12)),
      Instruction::LocalSet(v_len),
      // Match first occurrence only, still freeing all entries.
      Instruction::LocalGet(found_str),
      Instruction::I32Eqz,
      Instruction::LocalGet(k_len),
      Instruction::LocalGet(key_len),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(eq),
      Instruction::I32Const(0),
      Instruction::LocalSet(cmp_i),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(cmp_i),
      Instruction::LocalGet(k_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(k_ptr),
      Instruction::LocalGet(cmp_i),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalGet(0),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(cmp_i),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(eq),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(cmp_i),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(cmp_i),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(eq),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(found_str),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(k_ptr),
      Instruction::LocalGet(k_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entries),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(count),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(count),
      Instruction::I32Const(16),
      Instruction::I32Mul,
      Instruction::Call(free_idx),
      Instruction::End,
      // Consume key_str.
      Instruction::LocalGet(0),
      Instruction::Call(import_offset + FN_RC_DROP),
      // Allocate Option<String>.
      Instruction::I32Const(opt_layout.total_bytes),
      Instruction::Call(import_offset + FN_ALLOC),
      Instruction::LocalTee(out_opt),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(opt_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(found_str),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(some_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(out_opt),
      Instruction::LocalGet(found_str),
      Instruction::I32Store(mem_i32(some_off)),
      Instruction::Else,
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(none_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::End,
      Instruction::LocalGet(out_opt),
    ]);
    b.finish()
  }

  /// `&secure-random-bytes(size: f64, err_str: i32) -> Result<Buffer, String>` (consumes `err_str`).
  fn build_wasi_random_bytes_fn(&self, import_offset: u32, rand_module: &str) -> Function {
    let get_rand_idx = self.imp(rand_module, "get-random-bytes");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let res_layout = self.res_buffer_string_layout.as_ref().expect("Result<Buffer, String> layout");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    // Params: 0=size(f64), 1=err_str(i32)
    // Locals: 2=size_i32, 3=aligned, 4=buf_ptr, 5=retptr, 6=offset, 7=rem, 8=chunk_ptr, 9=chunk_len, 10=res_ptr
    let mut f = Function::new([(9, ValType::I32)]);

    // Validate integer `size` in `0..=65536`.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Trunc);
    f.instruction(&Instruction::F64Ne);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Lt);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Const(Ieee64::from(65_536.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(res_layout.total_bytes));
      f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(10));
      f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::I32Const(err_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32TruncF64U);
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::I32Const(19));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(crate::perceus_codegen::LARGE_BLOCK_SIZE_TAG));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(crate::perceus_codegen::FREE_LIST_MAX_BYTES));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(DESC_BUFFER));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Const(8));
      f.instruction(&Instruction::Call(realloc_idx));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(6));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalTee(7));
        f.instruction(&Instruction::I64ExtendI32U);
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(get_rand_idx));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load(mem_i32(4)));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::Call(free_idx));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(8));
          f.instruction(&Instruction::Call(free_idx));

          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));

          f.instruction(&Instruction::I32Const(res_layout.total_bytes));
          f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(10));
          f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(err_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(free_idx));

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(8));
      f.instruction(&Instruction::Call(free_idx));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));

    f.instruction(&Instruction::I32Const(res_layout.total_bytes));
    f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::End);
    f
  }

  /// Read bounded stream (stdin or file) into CABI `(ptr, len)` pair at `out_pair`.
  #[allow(clippy::too_many_arguments)]
  fn emit_wasi_03_stream_read_body(
    &self,
    b: &mut RawFnBuilder,
    is_file: bool,
    open_fn: Option<u32>,
    drop_desc_fn: Option<u32>,
    read_via_stream_idx: u32,
    stream_read_idx: u32,
    stream_drop_idx: u32,
    future_read_idx: u32,
    future_drop_idx: u32,
  ) {
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    let out_param = u32::from(is_file);
    let opened = b.i32();
    let pair = b.i32();
    let data = b.i32();
    let data_cap = b.i32();
    let new_cap = b.i32();
    let future_result = b.i32();
    let event = b.i32();
    let fd = b.i32();
    let stream = b.i32();
    let future = b.i32();
    let ws = b.i32();
    let count = b.i32();
    let requested = b.i32();
    let status = b.i32();
    let kind = b.i32();
    let progress = b.i32();
    let done = b.i32();
    let valid = b.i32();
    let stream_owned = b.i32();
    let future_status = b.i32();

    b.extend([
      Instruction::LocalGet(out_param),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(out_param),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
    ]);

    if let Some(open_idx) = open_fn {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(12),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(opened),
        Instruction::LocalGet(0),
        Instruction::I32Const(0),
        Instruction::I32Const(1),
        Instruction::LocalGet(opened),
        Instruction::Call(open_idx),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(opened),
        Instruction::I32Const(12),
        Instruction::Call(free_idx),
        Instruction::I32Const(0),
        Instruction::Return,
        Instruction::End,
        Instruction::LocalGet(opened),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalSet(fd),
      ]);
    }

    // Start with a modest 4 KiB buffer and grow via `cabi_realloc` up to `WASI_TEXT_FILE_LIMIT + 1`.
    b.extend([
      Instruction::I32Const(4096),
      Instruction::LocalSet(data_cap),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::LocalGet(data_cap),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(data),
    ]);
    for (sz, align, loc) in [(8, 4, pair), (32, 4, future_result), (8, 8, event)] {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(align),
        Instruction::I32Const(sz),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(loc),
      ]);
    }

    if is_file {
      b.extend([Instruction::LocalGet(fd), Instruction::I64Const(0)]);
    }
    b.extend([
      Instruction::LocalGet(pair),
      Instruction::Call(read_via_stream_idx),
      Instruction::LocalGet(pair),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(stream),
      Instruction::LocalGet(pair),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(future),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::I32Const(0),
      Instruction::LocalSet(count),
      Instruction::I32Const(0),
      Instruction::LocalSet(done),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(done),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::BrIf(1),
      // Grow `data` when full and under `WASI_TEXT_FILE_LIMIT + 1`.
      Instruction::LocalGet(count),
      Instruction::LocalGet(data_cap),
      Instruction::I32Eq,
      Instruction::LocalGet(data_cap),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
      Instruction::I32LtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(data_cap),
      Instruction::I32Const(1),
      Instruction::I32Shl,
      Instruction::LocalTee(new_cap),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
      Instruction::LocalSet(new_cap),
      Instruction::End,
      Instruction::LocalGet(data),
      Instruction::LocalGet(data_cap),
      Instruction::I32Const(1),
      Instruction::LocalGet(new_cap),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(data),
      Instruction::LocalGet(new_cap),
      Instruction::LocalSet(data_cap),
      Instruction::End,
      Instruction::LocalGet(data_cap),
      Instruction::LocalGet(count),
      Instruction::I32Sub,
      Instruction::I32Const(64 * 1024),
      Instruction::I32LtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::LocalGet(data_cap),
      Instruction::LocalGet(count),
      Instruction::I32Sub,
      Instruction::Else,
      Instruction::I32Const(64 * 1024),
      Instruction::End,
      Instruction::LocalSet(requested),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(data),
      Instruction::LocalGet(count),
      Instruction::I32Add,
      Instruction::LocalGet(requested),
      Instruction::Call(stream_read_idx),
      Instruction::LocalSet(status),
      Instruction::LocalGet(status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(stream),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(status),
      Instruction::LocalGet(stream),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::LocalSet(kind),
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(progress),
      Instruction::LocalGet(requested),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(count),
      Instruction::LocalGet(progress),
      Instruction::I32Add,
      Instruction::LocalTee(count),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(done),
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(kind),
      Instruction::I32Eqz,
      Instruction::LocalGet(progress),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::I32Or,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Ne,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop_idx),
      Instruction::End,
      Instruction::LocalGet(valid),
      Instruction::LocalSet(stream_owned),
      Instruction::LocalGet(future),
      Instruction::LocalGet(future_result),
      Instruction::Call(future_read_idx),
      Instruction::LocalTee(future_status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(4),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(future),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(future_status),
      Instruction::LocalGet(future),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(future_status),
      Instruction::I32Eqz,
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::LocalGet(valid),
      Instruction::I32And,
      Instruction::LocalGet(done),
      Instruction::I32And,
      Instruction::LocalSet(valid),
    ]);

    if is_file {
      // Reclaim optional `error-code::other(option<string>)` if future errored.
      b.extend([
        Instruction::LocalGet(future_status),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(future_result),
        Instruction::I32Load8U(mem_u8(0)),
        Instruction::I32Const(1),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(future_result),
        Instruction::I32Load8U(mem_u8(4)),
        Instruction::I32Const(36),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(future_result),
        Instruction::I32Load8U(mem_u8(8)),
        Instruction::I32Const(1),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(future_result),
        Instruction::I32Load(mem_i32(12)),
        Instruction::LocalGet(future_result),
        Instruction::I32Load(mem_i32(16)),
        Instruction::Call(free_idx),
        Instruction::End,
        Instruction::End,
        Instruction::End,
        Instruction::End,
      ]);
    }

    b.extend([
      Instruction::LocalGet(stream_owned),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop_idx),
      Instruction::End,
      Instruction::LocalGet(future),
      Instruction::Call(future_drop_idx),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
    ]);

    if let Some(drop_desc) = drop_desc_fn {
      b.extend([
        Instruction::LocalGet(fd),
        Instruction::Call(drop_desc),
        Instruction::LocalGet(opened),
        Instruction::I32Const(12),
        Instruction::Call(free_idx),
      ]);
    }

    for (loc, sz) in [(pair, 8), (future_result, 32), (event, 8)] {
      b.extend([Instruction::LocalGet(loc), Instruction::I32Const(sz), Instruction::Call(free_idx)]);
    }

    // Store `(data, count, data_cap)` -> caller frees `(data, data_cap)`.
    b.extend([
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_param),
      Instruction::LocalGet(data),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(out_param),
      Instruction::LocalGet(count),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(out_param),
      Instruction::LocalGet(data_cap),
      Instruction::I32Store(mem_i32(8)),
      Instruction::I32Const(1),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(data),
      Instruction::LocalGet(data_cap),
      Instruction::Call(free_idx),
      Instruction::I32Const(0),
    ]);
  }

  /// `read-stdin-text() -> Result<String, String>` on WASI 0.3.1.
  fn build_wasi_03_read_stdin_fn(&self, env: &CompileEnv<'_>) -> Function {
    let m = "wasi:cli/stdin@0.3.1";
    let read_via = self.imp(m, "read-via-stream");
    let s_read = self.imp(m, "[async-lower][stream-read-0]read-via-stream");
    let s_drop = self.imp(m, "[stream-drop-readable-0]read-via-stream");
    let f_read = self.imp(m, "[future-read-1]read-via-stream");
    let f_drop = self.imp(m, "[future-drop-readable-1]read-via-stream");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");
    let (err_ro_addr, err_ro_len) = env.registry.lookup_string(READ_STDIN_ERR_MSG);
    let res_layout = self.res_string_string_layout.as_ref().expect("Result<String, String>");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let ok_off = 16u64;
    let err_off = 16u64;
    let res_hdr = res_layout.kind_and_size;

    // Implement an inline stream read into a 12-byte scratch `(ptr, len, cap)` then wrap Result.
    let mut b = RawFnBuilder::new(0);
    // Delegate via local scratch block using a sub-helper pattern:
    // Actually we can allocate 12-byte `out_triple` and run the stdin stream read inline!
    let out_triple = b.i32();
    let ok_flag = b.i32();
    let d_ptr = b.i32();
    let d_len = b.i32();
    let d_cap = b.i32();
    let payload_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(out_triple),
    ]);

    // Inline stdin stream read storing `(ptr, len, cap)` at `out_triple` and setting `ok_flag`.
    {
      let pair = b.i32();
      let data = b.i32();
      let data_cap = b.i32();
      let new_cap = b.i32();
      let future_result = b.i32();
      let event = b.i32();
      let stream = b.i32();
      let future = b.i32();
      let ws = b.i32();
      let count = b.i32();
      let requested = b.i32();
      let status = b.i32();
      let kind = b.i32();
      let progress = b.i32();
      let done = b.i32();
      let valid = b.i32();
      let stream_owned = b.i32();
      let future_status = b.i32();
      let ws_new = self.imp("$root", "[waitable-set-new]");
      let ws_wait = self.imp("$root", "[waitable-set-wait]");
      let ws_drop = self.imp("$root", "[waitable-set-drop]");
      let w_join = self.imp("$root", "[waitable-join]");

      b.extend([
        Instruction::I32Const(4096),
        Instruction::LocalSet(data_cap),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(1),
        Instruction::LocalGet(data_cap),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(data),
      ]);
      for (sz, align, loc) in [(8, 4, pair), (32, 4, future_result), (8, 8, event)] {
        b.extend([
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(align),
          Instruction::I32Const(sz),
          Instruction::Call(realloc_idx),
          Instruction::LocalSet(loc),
        ]);
      }
      b.extend([
        Instruction::LocalGet(pair),
        Instruction::Call(read_via),
        Instruction::LocalGet(pair),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalSet(stream),
        Instruction::LocalGet(pair),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(future),
        Instruction::Call(ws_new),
        Instruction::LocalSet(ws),
        Instruction::I32Const(0),
        Instruction::LocalSet(count),
        Instruction::I32Const(0),
        Instruction::LocalSet(done),
        Instruction::I32Const(1),
        Instruction::LocalSet(valid),
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(done),
        Instruction::LocalGet(valid),
        Instruction::I32Eqz,
        Instruction::I32Or,
        Instruction::BrIf(1),
        Instruction::LocalGet(count),
        Instruction::LocalGet(data_cap),
        Instruction::I32Eq,
        Instruction::LocalGet(data_cap),
        Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
        Instruction::I32LtU,
        Instruction::I32And,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(data_cap),
        Instruction::I32Const(1),
        Instruction::I32Shl,
        Instruction::LocalTee(new_cap),
        Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
        Instruction::LocalSet(new_cap),
        Instruction::End,
        Instruction::LocalGet(data),
        Instruction::LocalGet(data_cap),
        Instruction::I32Const(1),
        Instruction::LocalGet(new_cap),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(data),
        Instruction::LocalGet(new_cap),
        Instruction::LocalSet(data_cap),
        Instruction::End,
        Instruction::LocalGet(data_cap),
        Instruction::LocalGet(count),
        Instruction::I32Sub,
        Instruction::I32Const(64 * 1024),
        Instruction::I32LtU,
        Instruction::If(BlockType::Result(ValType::I32)),
        Instruction::LocalGet(data_cap),
        Instruction::LocalGet(count),
        Instruction::I32Sub,
        Instruction::Else,
        Instruction::I32Const(64 * 1024),
        Instruction::End,
        Instruction::LocalSet(requested),
        Instruction::LocalGet(stream),
        Instruction::LocalGet(data),
        Instruction::LocalGet(count),
        Instruction::I32Add,
        Instruction::LocalGet(requested),
        Instruction::Call(s_read),
        Instruction::LocalSet(status),
        Instruction::LocalGet(status),
        Instruction::I32Const(-1),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(stream),
        Instruction::LocalGet(ws),
        Instruction::Call(w_join),
        Instruction::LocalGet(ws),
        Instruction::LocalGet(event),
        Instruction::Call(ws_wait),
        Instruction::I32Const(2),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalGet(stream),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(status),
        Instruction::LocalGet(stream),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::End,
        Instruction::LocalGet(status),
        Instruction::I32Const(15),
        Instruction::I32And,
        Instruction::LocalSet(kind),
        Instruction::LocalGet(status),
        Instruction::I32Const(4),
        Instruction::I32ShrU,
        Instruction::LocalTee(progress),
        Instruction::LocalGet(requested),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(count),
        Instruction::LocalGet(progress),
        Instruction::I32Add,
        Instruction::LocalTee(count),
        Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(0),
        Instruction::LocalSet(valid),
        Instruction::End,
        Instruction::LocalGet(kind),
        Instruction::I32Const(1),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(1),
        Instruction::LocalSet(done),
        Instruction::End,
        Instruction::LocalGet(kind),
        Instruction::I32Const(0),
        Instruction::I32Ne,
        Instruction::LocalGet(kind),
        Instruction::I32Eqz,
        Instruction::LocalGet(progress),
        Instruction::I32Eqz,
        Instruction::I32And,
        Instruction::I32Or,
        Instruction::LocalGet(kind),
        Instruction::I32Const(1),
        Instruction::I32Ne,
        Instruction::I32And,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(0),
        Instruction::LocalSet(valid),
        Instruction::End,
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
        Instruction::LocalGet(valid),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(stream),
        Instruction::Call(s_drop),
        Instruction::End,
        Instruction::LocalGet(valid),
        Instruction::LocalSet(stream_owned),
        Instruction::LocalGet(future),
        Instruction::LocalGet(future_result),
        Instruction::Call(f_read),
        Instruction::LocalTee(future_status),
        Instruction::I32Const(-1),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(future),
        Instruction::LocalGet(ws),
        Instruction::Call(w_join),
        Instruction::LocalGet(ws),
        Instruction::LocalGet(event),
        Instruction::Call(ws_wait),
        Instruction::I32Const(4),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalGet(future),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(future_status),
        Instruction::LocalGet(future),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::End,
        Instruction::LocalGet(future_status),
        Instruction::I32Eqz,
        Instruction::LocalGet(future_result),
        Instruction::I32Load8U(mem_u8(0)),
        Instruction::I32Eqz,
        Instruction::I32And,
        Instruction::LocalGet(valid),
        Instruction::I32And,
        Instruction::LocalGet(done),
        Instruction::I32And,
        Instruction::LocalSet(ok_flag),
        Instruction::LocalGet(stream_owned),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(stream),
        Instruction::Call(s_drop),
        Instruction::End,
        Instruction::LocalGet(future),
        Instruction::Call(f_drop),
        Instruction::LocalGet(ws),
        Instruction::Call(ws_drop),
      ]);
      for (loc, sz) in [(pair, 8), (future_result, 32), (event, 8)] {
        b.extend([Instruction::LocalGet(loc), Instruction::I32Const(sz), Instruction::Call(free_idx)]);
      }
      b.extend([
        Instruction::LocalGet(data),
        Instruction::LocalSet(d_ptr),
        Instruction::LocalGet(count),
        Instruction::LocalSet(d_len),
        Instruction::LocalGet(data_cap),
        Instruction::LocalSet(d_cap),
      ]);
    }

    b.extend([
      Instruction::LocalGet(out_triple),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_len),
      Instruction::Call(utf8_idx),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(payload_str),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_cap),
      Instruction::Call(free_idx),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload_str),
      Instruction::I32Store(mem_i32(ok_off)),
      Instruction::Else,
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_cap),
      Instruction::Call(free_idx),
      Instruction::I32Const(err_ro_addr),
      Instruction::I32Const(err_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(payload_str),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload_str),
      Instruction::I32Store(mem_i32(err_off)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// Select longest matching WASI 0.3.1 preopen directory for Perceus `path_str`.
  fn build_wasi_03_select_preopen_fn(&self) -> Function {
    let get_dirs = self.imp("wasi:filesystem/preopens@0.3.1", "get-directories");
    let drop_desc = self.imp("wasi:filesystem/types@0.3.1", "[resource-drop]descriptor");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let route_idx = self.fn_fs_route_path.expect("route_path");

    // params: 0 = Perceus path_str (DESC_STRING), 1 = 12-byte out `{fd, rel_ptr, rel_len}`
    let mut b = RawFnBuilder::new(2);
    let retptr = b.i32();
    let entries = b.i32();
    let count = b.i32();
    let index = b.i32();
    let entry = b.i32();
    let candidate = b.i32();
    let best_offset = b.i32();
    let best_index = b.i32();
    let path_len = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(retptr),
      Instruction::LocalGet(retptr),
      Instruction::Call(get_dirs),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(entries),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(count),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::I32Const(-1),
      Instruction::LocalSet(best_offset),
      Instruction::I32Const(-1),
      Instruction::LocalSet(best_index),
      Instruction::LocalGet(1),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(1),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(1),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(count),
      Instruction::I32Const(WASI_PREOPEN_FD_LIMIT),
      Instruction::I32LeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(index),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(index),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(index),
      Instruction::I32Const(12),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalSet(entry),
      Instruction::LocalGet(0),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::Call(route_idx),
      Instruction::LocalTee(candidate),
      Instruction::LocalGet(best_offset),
      Instruction::I32GtS,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(candidate),
      Instruction::LocalSet(best_offset),
      Instruction::LocalGet(index),
      Instruction::LocalSet(best_index),
      Instruction::End,
      Instruction::LocalGet(index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(index),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::LocalSet(index),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(index),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(index),
      Instruction::I32Const(12),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalSet(entry),
      Instruction::LocalGet(index),
      Instruction::LocalGet(best_index),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(0)),
      Instruction::I32Store(mem_i32(0)),
      Instruction::Else,
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::End,
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::Call(free_idx),
      Instruction::LocalGet(index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(index),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entries),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(count),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(count),
      Instruction::I32Const(12),
      Instruction::I32Mul,
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(best_index),
      Instruction::I32Const(0),
      Instruction::I32LtS,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_len),
      Instruction::LocalGet(1),
      Instruction::LocalGet(0),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(best_offset),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(1),
      Instruction::LocalGet(path_len),
      Instruction::LocalGet(best_offset),
      Instruction::I32Sub,
      Instruction::I32Store(mem_i32(8)),
      Instruction::I32Const(1),
    ]);
    b.finish()
  }

  /// Open a file relative to a selected WASI 0.3.1 preopen descriptor.
  fn build_wasi_03_open_at_fn(&self) -> Function {
    let select_idx = self.fn_fs_select_preopen.expect("select_preopen");
    let open_idx = self.imp("wasi:filesystem/types@0.3.1", "[async-lower][method]descriptor.open-at");
    let drop_desc = self.imp("wasi:filesystem/types@0.3.1", "[resource-drop]descriptor");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let sub_drop = self.imp("$root", "[subtask-drop]");

    // params: 0 = path_str, 1 = open_flags, 2 = desc_flags, 3 = 12-byte out
    let mut b = RawFnBuilder::new(4);
    let params = b.i32();
    let result = b.i32();
    let event = b.i32();
    let status = b.i32();
    let subtask = b.i32();
    let ws = b.i32();
    let completed = b.i32();
    let success = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalGet(3),
      Instruction::Call(select_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      // An exact match on a named preopen produces `rel_len == 0`:
      // reject it for file opens, and open `"."` for directory opens (`open_flags & 2 != 0`).
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Eqz,
      Instruction::LocalGet(1),
      Instruction::I32Const(2),
      Instruction::I32And,
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
    ]);
    for (sz, align, loc) in [(24, 4, params), (32, 4, result), (8, 8, event)] {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(align),
        Instruction::I32Const(sz),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(loc),
      ]);
    }
    b.extend([
      Instruction::LocalGet(params),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(0)),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(params),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(params),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Store8(mem_u8(20)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(params),
      Instruction::I32Const(20),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(params),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(12)),
      Instruction::Else,
      Instruction::LocalGet(params),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Store(mem_i32(12)),
      Instruction::End,
      Instruction::LocalGet(params),
      Instruction::LocalGet(1),
      Instruction::I32Store8(mem_u8(16)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(2),
      Instruction::I32Store8(mem_u8(17)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(result),
      Instruction::Call(open_idx),
      Instruction::LocalTee(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(subtask),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::LocalGet(subtask),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::I32Const(0),
      Instruction::LocalSet(completed),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(1),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(subtask),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(completed),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::BrIf(1),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(subtask),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::LocalGet(subtask),
      Instruction::Call(sub_drop),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::Else,
      Instruction::LocalGet(status),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::LocalSet(completed),
      Instruction::End,
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::I32Const(0),
      Instruction::LocalSet(success),
      Instruction::LocalGet(completed),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::LocalGet(result),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Store(mem_i32(0)),
      Instruction::I32Const(1),
      Instruction::LocalSet(success),
      Instruction::Else,
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Const(36),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(8)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(result),
      Instruction::I32Load(mem_i32(12)),
      Instruction::LocalGet(result),
      Instruction::I32Load(mem_i32(16)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(params),
      Instruction::I32Const(24),
      Instruction::Call(free_idx),
      Instruction::LocalGet(result),
      Instruction::I32Const(32),
      Instruction::Call(free_idx),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(success),
    ]);
    b.finish()
  }

  /// `$wasi_fs_read_raw(path_str: i32, out_triple: i32) -> i32` (`1` = success, `out_triple = {ptr, len, cap}`).
  fn build_wasi_03_fs_read_raw_fn(&self) -> Function {
    let ft = "wasi:filesystem/types@0.3.1";
    let mut b = RawFnBuilder::new(2);
    self.emit_wasi_03_stream_read_body(
      &mut b,
      true,
      self.fn_fs_open_at,
      Some(self.imp(ft, "[resource-drop]descriptor")),
      self.imp(ft, "[method]descriptor.read-via-stream"),
      self.imp(ft, "[async-lower][stream-read-0][method]descriptor.read-via-stream"),
      self.imp(ft, "[stream-drop-readable-0][method]descriptor.read-via-stream"),
      self.imp(ft, "[future-read-1][method]descriptor.read-via-stream"),
      self.imp(ft, "[future-drop-readable-1][method]descriptor.read-via-stream"),
    );
    b.finish()
  }

  /// `FsPath .read-text` / `.read-bytes` (consumes `fspath_ptr`, returns `Result<String|Buffer, String>`).
  fn build_wasi_03_fs_read_result_fn(&self, env: &CompileEnv<'_>, as_text: bool) -> Function {
    let read_raw = self.fn_fs_read_raw.expect("fs_read_raw");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let copy_idx = if as_text {
      self.fn_str_from_cabi.expect("str_from_cabi")
    } else {
      self.fn_buf_from_cabi.expect("buf_from_cabi")
    };
    let (err_ro_addr, err_ro_len) = env
      .registry
      .lookup_string(if as_text { FS_READ_ERR_MSG } else { FS_READ_BYTES_ERR_MSG });
    let res_layout = if as_text {
      self.res_string_string_layout.as_ref().expect("Result<String, String>")
    } else {
      self.res_buffer_string_layout.as_ref().expect("Result<Buffer, String>")
    };
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let ok_off = 16u64;
    let err_off = 16u64;
    let res_hdr = res_layout.kind_and_size;

    // param 0: fspath_ptr (consumed)
    let mut b = RawFnBuilder::new(1);
    let path_str = b.i32();
    let triple = b.i32();
    let ok_flag = b.i32();
    let d_ptr = b.i32();
    let d_len = b.i32();
    let d_cap = b.i32();
    let payload = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(triple),
      Instruction::LocalGet(path_str),
      Instruction::LocalGet(triple),
      Instruction::Call(read_raw),
      Instruction::LocalSet(ok_flag),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(triple),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(d_ptr),
      Instruction::LocalGet(triple),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(d_len),
      Instruction::LocalGet(triple),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(d_cap),
      Instruction::LocalGet(triple),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
    ]);

    if as_text {
      b.extend([
        Instruction::LocalGet(ok_flag),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(d_ptr),
        Instruction::LocalGet(d_len),
        Instruction::Call(utf8_idx),
        Instruction::If(BlockType::Empty),
        Instruction::Else,
        Instruction::LocalGet(d_ptr),
        Instruction::LocalGet(d_cap),
        Instruction::Call(free_idx),
        Instruction::I32Const(0),
        Instruction::LocalSet(ok_flag),
        Instruction::End,
        Instruction::End,
      ]);
    }

    b.extend([
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_len),
      Instruction::Call(copy_idx),
      Instruction::LocalSet(payload),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_cap),
      Instruction::Call(free_idx),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload),
      Instruction::I32Store(mem_i32(ok_off)),
      Instruction::Else,
      Instruction::I32Const(err_ro_addr),
      Instruction::I32Const(err_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(payload),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload),
      Instruction::I32Store(mem_i32(err_off)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// `FsPath .write-text!` / `.write-bytes!` (consumes `fspath_ptr` & `payload_ptr`, returns `Result<Unit, String>`).
  fn build_wasi_03_fs_write_fn(&self, env: &CompileEnv<'_>) -> Function {
    let ft = "wasi:filesystem/types@0.3.1";
    let open_idx = self.fn_fs_open_at.expect("open_at");
    let drop_desc = self.imp(ft, "[resource-drop]descriptor");
    let stream_new = self.imp(ft, "[stream-new-0][method]descriptor.write-via-stream");
    let stream_write = self.imp(ft, "[stream-write-0][method]descriptor.write-via-stream");
    let stream_drop = self.imp(ft, "[stream-drop-writable-0][method]descriptor.write-via-stream");
    let write_via = self.imp(ft, "[method]descriptor.write-via-stream");
    let future_read = self.imp(ft, "[future-read-1][method]descriptor.write-via-stream");
    let future_drop = self.imp(ft, "[future-drop-readable-1][method]descriptor.write-via-stream");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let (err_ro_addr, err_ro_len) = env.registry.lookup_string(FS_WRITE_ERR_MSG);
    let res_layout = self.res_unit_string_layout.as_ref().expect("Result<Unit, String>");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let ok_off = 16u64;
    let err_off = 16u64;
    let res_hdr = res_layout.kind_and_size;

    // params: 0 = fspath_ptr (consumed), 1 = payload_ptr (DESC_STRING or DESC_BUFFER, consumed)
    let mut b = RawFnBuilder::new(2);
    let path_str = b.i32();
    let length = b.i32();
    let opened = b.i32();
    let fd = b.i32();
    let pair = b.i64();
    let reader = b.i32();
    let writer = b.i32();
    let future = b.i32();
    let ws = b.i32();
    let event = b.i32();
    let future_result = b.i32();
    let offset = b.i32();
    let requested = b.i32();
    let status = b.i32();
    let progress = b.i32();
    let valid = b.i32();
    let err_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::LocalGet(1),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(length),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
      Instruction::I32LeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(opened),
      Instruction::LocalGet(path_str),
      Instruction::I32Const(9), // create | truncate
      Instruction::I32Const(2), // descriptor-flags::write
      Instruction::LocalGet(opened),
      Instruction::Call(open_idx),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(opened),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(fd),
      Instruction::Call(stream_new),
      Instruction::LocalSet(pair),
      Instruction::LocalGet(pair),
      Instruction::I32WrapI64,
      Instruction::LocalSet(reader),
      Instruction::LocalGet(pair),
      Instruction::I64Const(32),
      Instruction::I64ShrU,
      Instruction::I32WrapI64,
      Instruction::LocalSet(writer),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(reader),
      Instruction::I64Const(0),
      Instruction::Call(write_via),
      Instruction::LocalSet(future),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(32),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(future_result),
      Instruction::I32Const(0),
      Instruction::LocalSet(offset),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(length),
      Instruction::I32GeU,
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::BrIf(1),
      Instruction::LocalGet(length),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::I32Const(64 * 1024),
      Instruction::I32LtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::LocalGet(length),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::Else,
      Instruction::I32Const(64 * 1024),
      Instruction::End,
      Instruction::LocalSet(requested),
      Instruction::LocalGet(writer),
      Instruction::LocalGet(1),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(offset),
      Instruction::I32Add,
      Instruction::LocalGet(requested),
      Instruction::Call(stream_write),
      Instruction::LocalTee(status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(writer),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(3),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(writer),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(status),
      Instruction::LocalGet(writer),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(progress),
      Instruction::I32Eqz,
      Instruction::LocalGet(progress),
      Instruction::LocalGet(requested),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(progress),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::End,
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(writer),
      Instruction::Call(stream_drop),
      Instruction::LocalGet(future),
      Instruction::LocalGet(future_result),
      Instruction::Call(future_read),
      Instruction::LocalTee(status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(4),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(future),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(status),
      Instruction::LocalGet(future),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Eqz,
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::LocalGet(valid),
      Instruction::I32And,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(length),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::LocalSet(valid),
      // Free optional `error-code::other(option<string>)` if future errored.
      Instruction::LocalGet(status),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Const(36),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(8)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load(mem_i32(12)),
      Instruction::LocalGet(future_result),
      Instruction::I32Load(mem_i32(16)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(future),
      Instruction::Call(future_drop),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::LocalGet(fd),
      Instruction::Call(drop_desc),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(future_result),
      Instruction::I32Const(32),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(opened),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::End,
      // Consume both Perceus args (`fspath` + `payload`).
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      // Build Result<Unit, String>.
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(ok_off)),
      Instruction::Else,
      Instruction::I32Const(err_ro_addr),
      Instruction::I32Const(err_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(err_str),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(err_str),
      Instruction::I32Store(mem_i32(err_off)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// Suspend WASI 0.3.1 command task for `ms` milliseconds (`(ms: f64, err_str: i32) -> Result<Unit, String>`).
  /// Consumes `err_str` (`rc` transferred on `:err`, or `FN_RC_DROP`ped on `:ok`).
  fn build_wasi_03_wait_fn(&self, import_offset: u32) -> Function {
    let wait_for_idx = self.imp("wasi:clocks/monotonic-clock@0.3.1", "[async-lower]wait-for");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let sub_drop = self.imp("$root", "[subtask-drop]");
    let res_layout = self.res_unit_string_layout.as_ref().expect("Result<Unit, String>");
    let res_hdr = res_layout.kind_and_size;
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    // params: 0 = ms (f64), 1 = err_str (i32)
    let mut b = RawFnBuilder::new(2);
    let status = b.i32();
    let subtask = b.i32();
    let ws = b.i32();
    let event = b.i32();
    let ok_flag = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::LocalGet(0),
      Instruction::LocalGet(0),
      Instruction::F64Trunc,
      Instruction::F64Ne,
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(0.0)),
      Instruction::F64Lt,
      Instruction::I32Or,
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(4_294_967_295.0)),
      Instruction::F64Gt,
      Instruction::I32Or,
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(0.0)),
      Instruction::F64Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(ok_flag),
      Instruction::Else,
      Instruction::LocalGet(0),
      Instruction::I64TruncF64U,
      Instruction::I64Const(1_000_000),
      Instruction::I64Mul,
      Instruction::Call(wait_for_idx),
      Instruction::LocalTee(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(subtask),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::LocalGet(subtask),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(1),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(subtask),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(ok_flag),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::BrIf(1),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(subtask),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::LocalGet(subtask),
      Instruction::Call(sub_drop),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::Else,
      Instruction::LocalGet(status),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::Call(import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// WASI Preview 1 `get-args` (`() -> List<String>`).
  fn build_preview1_get_args_fn(&self, import_offset: u32) -> Function {
    let sizes_idx = self.preview1_args_sizes_idx.expect("args_sizes_get");
    let get_idx = self.preview1_args_get_idx.expect("args_get");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_new_idx = import_offset + FN_STR_FROM_RODATA;

    let mut b = RawFnBuilder::new(0);
    let sizes_ptr = b.i32();
    let count = b.i32();
    let buf_size = b.i32();
    let alloc_buf_size = b.i32();
    let argv_bytes = b.i32();
    let argv = b.i32();
    let buf = b.i32();
    let buf_end = b.i32();
    let list_ptr = b.i32();
    let idx = b.i32();
    let arg_start = b.i32();
    let arg_end = b.i32();
    let arg_len = b.i32();
    let next_min = b.i32();
    let str_ptr = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalTee(sizes_ptr),
      Instruction::LocalGet(sizes_ptr),
      Instruction::I32Const(4),
      Instruction::I32Add,
      Instruction::Call(sizes_idx),
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(sizes_ptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(count),
      Instruction::LocalGet(sizes_ptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(buf_size),
      Instruction::LocalGet(sizes_ptr),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      // Empty Perceus DESC_LIST_HEAP (16 bytes).
      Instruction::I32Const(16),
      Instruction::Call(import_offset + FN_ALLOC),
      Instruction::LocalTee(list_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const((16 << 16) | DESC_LIST_HEAP),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(12)),
      Instruction::LocalGet(count),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::I32Const(0x1000_0000),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(count),
      Instruction::I32Const(4),
      Instruction::I32Mul,
      Instruction::LocalSet(argv_bytes),
      Instruction::LocalGet(buf_size),
      Instruction::I32Const(1),
      Instruction::LocalGet(buf_size),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::Select,
      Instruction::LocalSet(alloc_buf_size),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::LocalGet(argv_bytes),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(argv),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::LocalGet(alloc_buf_size),
      Instruction::Call(realloc_idx),
      Instruction::LocalTee(buf),
      Instruction::LocalGet(buf_size),
      Instruction::I32Add,
      Instruction::LocalSet(buf_end),
      Instruction::LocalGet(argv),
      Instruction::LocalGet(buf),
      Instruction::Call(get_idx),
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::LocalSet(idx),
      Instruction::LocalGet(buf),
      Instruction::LocalSet(next_min),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(idx),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(argv),
      Instruction::LocalGet(idx),
      Instruction::I32Const(4),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalTee(arg_start),
      Instruction::LocalGet(next_min),
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(arg_start),
      Instruction::LocalSet(arg_end),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(arg_end),
      Instruction::LocalGet(buf_end),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(arg_end),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(arg_end),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(arg_end),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(arg_end),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(next_min),
      Instruction::LocalGet(arg_end),
      Instruction::LocalGet(arg_start),
      Instruction::I32Sub,
      Instruction::LocalSet(arg_len),
      Instruction::LocalGet(arg_start),
      Instruction::LocalGet(arg_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(arg_start),
      Instruction::LocalGet(arg_len),
      Instruction::Call(str_new_idx),
      Instruction::LocalSet(str_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(DESC_LIST_HEAP),
      Instruction::Call(import_offset + FN_LIST_PREPARE_APPEND),
      Instruction::LocalTee(list_ptr),
      Instruction::LocalGet(idx),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(str_ptr),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(argv),
      Instruction::LocalGet(argv_bytes),
      Instruction::Call(free_idx),
      Instruction::LocalGet(buf),
      Instruction::LocalGet(alloc_buf_size),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(list_ptr),
    ]);
    b.finish()
  }

  /// WASI Preview 1 `get-env` (`(key_str: i32) -> Option<String>`, consumes `key_str`).
  fn build_preview1_get_env_fn(&self, import_offset: u32) -> Function {
    let sizes_idx = self.preview1_environ_sizes_idx.expect("environ_sizes_get");
    let get_idx = self.preview1_environ_get_idx.expect("environ_get");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_new_idx = import_offset + FN_STR_FROM_RODATA;
    let opt_layout = self.opt_string_layout.as_ref().expect("Option<String> layout");
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
    let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;

    let mut b = RawFnBuilder::new(1);
    let key_len = b.i32();
    let sizes_ptr = b.i32();
    let count = b.i32();
    let buf_size = b.i32();
    let alloc_buf_size = b.i32();
    let env_bytes = b.i32();
    let environ = b.i32();
    let buf = b.i32();
    let buf_end = b.i32();
    let found_str = b.i32();
    let idx = b.i32();
    let entry = b.i32();
    let entry_end = b.i32();
    let entry_len = b.i32();
    let cmp_i = b.i32();
    let eq = b.i32();
    let val_ptr = b.i32();
    let val_len = b.i32();
    let out_opt = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(key_len),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalTee(sizes_ptr),
      Instruction::LocalGet(sizes_ptr),
      Instruction::I32Const(4),
      Instruction::I32Add,
      Instruction::Call(sizes_idx),
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(sizes_ptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(count),
      Instruction::LocalGet(sizes_ptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(buf_size),
      Instruction::LocalGet(sizes_ptr),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::I32Const(0),
      Instruction::LocalSet(found_str),
      Instruction::LocalGet(count),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::I32Const(0x1000_0000),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(count),
      Instruction::I32Const(4),
      Instruction::I32Mul,
      Instruction::LocalSet(env_bytes),
      Instruction::LocalGet(buf_size),
      Instruction::I32Const(1),
      Instruction::LocalGet(buf_size),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::Select,
      Instruction::LocalSet(alloc_buf_size),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::LocalGet(env_bytes),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(environ),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::LocalGet(alloc_buf_size),
      Instruction::Call(realloc_idx),
      Instruction::LocalTee(buf),
      Instruction::LocalGet(buf_size),
      Instruction::I32Add,
      Instruction::LocalSet(buf_end),
      Instruction::LocalGet(environ),
      Instruction::LocalGet(buf),
      Instruction::Call(get_idx),
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::LocalSet(idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(idx),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(environ),
      Instruction::LocalGet(idx),
      Instruction::I32Const(4),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalTee(entry),
      Instruction::LocalGet(buf),
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(entry),
      Instruction::LocalSet(entry_end),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(entry_end),
      Instruction::LocalGet(buf_end),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(entry_end),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(entry_end),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(entry_end),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(found_str),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entry_end),
      Instruction::LocalGet(entry),
      Instruction::I32Sub,
      Instruction::LocalTee(entry_len),
      Instruction::LocalGet(key_len),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entry),
      Instruction::LocalGet(key_len),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'=' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(eq),
      Instruction::I32Const(0),
      Instruction::LocalSet(cmp_i),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(cmp_i),
      Instruction::LocalGet(key_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entry),
      Instruction::LocalGet(cmp_i),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalGet(0),
      Instruction::LocalGet(cmp_i),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(12)),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(eq),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(cmp_i),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(cmp_i),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(eq),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entry),
      Instruction::LocalGet(key_len),
      Instruction::I32Add,
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalTee(val_ptr),
      Instruction::LocalGet(entry_end),
      Instruction::LocalGet(val_ptr),
      Instruction::I32Sub,
      Instruction::LocalTee(val_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(val_ptr),
      Instruction::LocalGet(val_len),
      Instruction::Call(str_new_idx),
      Instruction::LocalSet(found_str),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(environ),
      Instruction::LocalGet(env_bytes),
      Instruction::Call(free_idx),
      Instruction::LocalGet(buf),
      Instruction::LocalGet(alloc_buf_size),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::Call(import_offset + FN_RC_DROP),
      Instruction::I32Const(opt_layout.total_bytes),
      Instruction::Call(import_offset + FN_ALLOC),
      Instruction::LocalTee(out_opt),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(opt_layout.kind_and_size),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(found_str),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(some_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(out_opt),
      Instruction::LocalGet(found_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(none_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(out_opt),
    ]);
    b.finish()
  }

  /// WASI Preview 1 `FsPath .read-text` / `.read-bytes` (consumes `fspath_ptr`, returns `Result<String|Buffer, String>`).
  fn build_preview1_fs_read_fn(&self, env: &CompileEnv<'_>, as_text: bool) -> Function {
    let open_idx = self.fn_preview1_open_path.expect("preview1_open_path");
    let filestat_idx = self.preview1_fd_filestat_get_idx.expect("fd_filestat_get");
    let read_idx = self.preview1_fd_read_idx.expect("fd_read");
    let close_idx = self.preview1_fd_close_idx.expect("fd_close");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let (err_ro_addr, err_ro_len) = env
      .registry
      .lookup_string(if as_text { FS_READ_ERR_MSG } else { FS_READ_BYTES_ERR_MSG });
    let res_layout = if as_text {
      self.res_string_string_layout.as_ref().expect("Result<String, String>")
    } else {
      self.res_buffer_string_layout.as_ref().expect("Result<Buffer, String>")
    };
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let desc_kind = if as_text { DESC_STRING } else { DESC_BUFFER };

    let mut b = RawFnBuilder::new(1);
    let path_str = b.i32();
    let fd = b.i32();
    let scratch = b.i32();
    let iov = b.i32();
    let nread_ptr = b.i32();
    let size_i64 = b.i64();
    let file_size = b.i32();
    let aligned = b.i32();
    let size_tag = b.i32();
    let payload = b.i32();
    let offset = b.i32();
    let rem = b.i32();
    let read_now = b.i32();
    let read_ok = b.i32();
    let ok_flag = b.i32();
    let err_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::LocalGet(path_str),
      Instruction::I32Const(0),
      Instruction::I64Const((1_i64 << 1) | (1_i64 << 21)),
      Instruction::Call(open_idx),
      Instruction::LocalSet(fd),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::I32Const(0),
      Instruction::LocalSet(payload),
      Instruction::LocalGet(fd),
      Instruction::I32Const(0),
      Instruction::I32GeS,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(80),
      Instruction::Call(realloc_idx),
      Instruction::LocalTee(scratch),
      Instruction::I32Const(64),
      Instruction::I32Add,
      Instruction::LocalTee(iov),
      Instruction::I32Const(8),
      Instruction::I32Add,
      Instruction::LocalSet(nread_ptr),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(scratch),
      Instruction::Call(filestat_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(scratch),
      Instruction::I64Load(mem_f64(32)),
      Instruction::LocalTee(size_i64),
      Instruction::I64Const(i64::from(WASI_TEXT_FILE_LIMIT)),
      Instruction::I64LeU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(size_i64),
      Instruction::I32WrapI64,
      Instruction::LocalTee(file_size),
      Instruction::I32Const(12 + 7),
      Instruction::I32Add,
      Instruction::I32Const(!7),
      Instruction::I32And,
      Instruction::LocalTee(aligned),
      Instruction::I32Const(MIN_ALLOC_BYTES),
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(MIN_ALLOC_BYTES),
      Instruction::LocalSet(aligned),
      Instruction::End,
      Instruction::LocalGet(aligned),
      Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
      Instruction::LocalGet(aligned),
      Instruction::I32Const(FREE_LIST_MAX_BYTES),
      Instruction::I32LtU,
      Instruction::Select,
      Instruction::LocalSet(size_tag),
      Instruction::LocalGet(aligned),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(payload),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(payload),
      Instruction::LocalGet(size_tag),
      Instruction::I32Const(16),
      Instruction::I32Shl,
      Instruction::I32Const(desc_kind),
      Instruction::I32Or,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(payload),
      Instruction::LocalGet(file_size),
      Instruction::I32Store(mem_i32(8)),
      Instruction::I32Const(0),
      Instruction::LocalSet(offset),
      Instruction::I32Const(1),
      Instruction::LocalSet(read_ok),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(file_size),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(file_size),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::LocalSet(rem),
      Instruction::LocalGet(iov),
      Instruction::LocalGet(payload),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(offset),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(iov),
      Instruction::LocalGet(rem),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(iov),
      Instruction::I32Const(1),
      Instruction::LocalGet(nread_ptr),
      Instruction::Call(read_idx),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(read_ok),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(nread_ptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalTee(read_now),
      Instruction::I32Eqz,
      Instruction::LocalGet(read_now),
      Instruction::LocalGet(rem),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(read_ok),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(read_now),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(read_ok),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(fd),
      Instruction::Call(close_idx),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::LocalGet(scratch),
      Instruction::I32Const(80),
      Instruction::Call(free_idx),
    ]);

    if as_text {
      let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
      b.extend([
        Instruction::LocalGet(ok_flag),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(payload),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(file_size),
        Instruction::Call(utf8_idx),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(0),
        Instruction::LocalSet(ok_flag),
        Instruction::End,
        Instruction::End,
      ]);
    }

    b.extend([
      Instruction::LocalGet(ok_flag),
      Instruction::I32Eqz,
      Instruction::LocalGet(payload),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(payload),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(0),
      Instruction::LocalSet(payload),
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_layout.kind_and_size),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::I32Const(err_ro_addr),
      Instruction::I32Const(err_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(err_str),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(err_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// WASI Preview 1 `FsPath .write-text!` / `.write-bytes!` (consumes `fspath_ptr` & `payload_ptr`, returns `Result<Unit, String>`).
  fn build_preview1_fs_write_fn(&self, env: &CompileEnv<'_>) -> Function {
    let open_idx = self.fn_preview1_open_path.expect("preview1_open_path");
    let fd_write_idx = 0u32;
    let close_idx = self.preview1_fd_close_idx.expect("fd_close");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let (err_ro_addr, err_ro_len) = env.registry.lookup_string(FS_WRITE_ERR_MSG);
    let res_layout = self.res_unit_string_layout.as_ref().expect("Result<Unit, String>");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    let mut b = RawFnBuilder::new(2);
    let path_str = b.i32();
    let length = b.i32();
    let fd = b.i32();
    let iov = b.i32();
    let offset = b.i32();
    let rem = b.i32();
    let written = b.i32();
    let write_ok = b.i32();
    let ok_flag = b.i32();
    let err_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::LocalGet(1),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(length),
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
      Instruction::I32LeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(16),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(iov),
      Instruction::LocalGet(path_str),
      Instruction::I32Const(9),          // OFLAGS_CREAT | OFLAGS_TRUNC
      Instruction::I64Const(1_i64 << 6), // RIGHTS_FD_WRITE
      Instruction::Call(open_idx),
      Instruction::LocalTee(fd),
      Instruction::I32Const(0),
      Instruction::I32GeS,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(offset),
      Instruction::I32Const(1),
      Instruction::LocalSet(write_ok),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(length),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(length),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::LocalSet(rem),
      Instruction::LocalGet(iov),
      Instruction::LocalGet(1),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(offset),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(iov),
      Instruction::LocalGet(rem),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(iov),
      Instruction::I32Const(1),
      Instruction::LocalGet(iov),
      Instruction::I32Const(8),
      Instruction::I32Add,
      Instruction::Call(fd_write_idx),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(write_ok),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(iov),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(written),
      Instruction::I32Eqz,
      Instruction::LocalGet(written),
      Instruction::LocalGet(rem),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(write_ok),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(written),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(fd),
      Instruction::Call(close_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(write_ok),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(iov),
      Instruction::I32Const(16),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_layout.kind_and_size),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::I32Const(err_ro_addr),
      Instruction::I32Const(err_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(err_str),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(err_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// WASI Preview 1 preopen path router & `path_open` (`(path_str: i32, oflags: i32, rights_base: i64) -> i32`).
  /// Borrows `path_str`; rejects empty paths, leading `/`, NUL bytes, and `..` segments; never follows symlinks (`dirflags = 0`).
  fn build_preview1_open_path_fn(&self) -> Function {
    const WASI_PREOPEN_FD_LIMIT: i32 = 64;
    const WASI_PREOPEN_NAME_LIMIT: i32 = 4096;
    const SCRATCH_BYTES: i32 = WASI_PREOPEN_NAME_LIMIT + 16;

    let prestat_get_idx = self.preview1_prestat_get_idx.expect("fd_prestat_get");
    let prestat_name_idx = self.preview1_prestat_dir_name_idx.expect("fd_prestat_dir_name");
    let path_open_idx = self.preview1_path_open_idx.expect("path_open");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    let mut b = RawFnBuilder::new(3);
    let path_data = b.i32();
    let path_len = b.i32();
    let index = b.i32();
    let seg_start = b.i32();
    let byte = b.i32();
    let scratch = b.i32();
    let name_buf = b.i32();
    let fd = b.i32();
    let name_len = b.i32();
    let name_start = b.i32();
    let norm_len = b.i32();
    let rank = b.i32();
    let cmp_idx = b.i32();
    let matched = b.i32();
    let best_prefix = b.i32();
    let best_fd = b.i32();
    let cand_rel_ptr = b.i32();
    let cand_rel_len = b.i32();
    let best_rel_ptr = b.i32();
    let best_rel_len = b.i32();
    let out_fd = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalSet(path_data),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(path_len),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(-1),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(path_data),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(-1),
      Instruction::Return,
      Instruction::End,
      // Reject NUL and any `..` segment.
      Instruction::I32Const(0),
      Instruction::LocalSet(index),
      Instruction::I32Const(0),
      Instruction::LocalSet(seg_start),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(index),
      Instruction::LocalGet(path_len),
      Instruction::I32GtU,
      Instruction::BrIf(1),
      Instruction::LocalGet(index),
      Instruction::LocalGet(path_len),
      Instruction::I32Eq,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(b'/' as i32),
      Instruction::Else,
      Instruction::LocalGet(path_data),
      Instruction::LocalGet(index),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::End,
      Instruction::LocalTee(byte),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(-1),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(byte),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(index),
      Instruction::LocalGet(seg_start),
      Instruction::I32Sub,
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(path_data),
      Instruction::LocalGet(seg_start),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::LocalGet(path_data),
      Instruction::LocalGet(seg_start),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(1)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(-1),
      Instruction::Return,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(seg_start),
      Instruction::End,
      Instruction::LocalGet(index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(index),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      // Allocate scratch: [0..8] prestat / opened_fd, [8] '.', [16..] preopen name.
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(SCRATCH_BYTES),
      Instruction::Call(realloc_idx),
      Instruction::LocalTee(scratch),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Store8(mem_u8(8)),
      Instruction::LocalGet(scratch),
      Instruction::I32Const(16),
      Instruction::I32Add,
      Instruction::LocalSet(name_buf),
      Instruction::I32Const(-1),
      Instruction::LocalSet(best_prefix),
      Instruction::I32Const(-1),
      Instruction::LocalSet(best_fd),
      Instruction::I32Const(3),
      Instruction::LocalSet(fd),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(fd),
      Instruction::I32Const(WASI_PREOPEN_FD_LIMIT),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(scratch),
      Instruction::Call(prestat_get_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(scratch),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalTee(name_len),
      Instruction::I32Const(WASI_PREOPEN_NAME_LIMIT),
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(name_buf),
      Instruction::LocalGet(name_len),
      Instruction::Call(prestat_name_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(name_start),
      Instruction::LocalGet(name_len),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name_buf),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(name_start),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(name_len),
      Instruction::LocalGet(name_start),
      Instruction::I32Sub,
      Instruction::LocalSet(norm_len),
      Instruction::LocalGet(norm_len),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name_buf),
      Instruction::LocalGet(name_start),
      Instruction::I32Add,
      Instruction::LocalGet(norm_len),
      Instruction::I32Add,
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(norm_len),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalSet(norm_len),
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::LocalSet(matched),
      Instruction::I32Const(0),
      Instruction::LocalSet(rank),
      // Root `.` or empty after stripping `/`.
      Instruction::LocalGet(norm_len),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(matched),
      Instruction::LocalGet(path_data),
      Instruction::LocalSet(cand_rel_ptr),
      Instruction::LocalGet(path_len),
      Instruction::LocalSet(cand_rel_len),
      Instruction::End,
      Instruction::LocalGet(norm_len),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name_buf),
      Instruction::LocalGet(name_start),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(matched),
      Instruction::LocalGet(path_data),
      Instruction::LocalSet(cand_rel_ptr),
      Instruction::LocalGet(path_len),
      Instruction::LocalSet(cand_rel_len),
      Instruction::End,
      Instruction::End,
      // Named root: either exact root match or `<root>/<subpath>`.
      Instruction::LocalGet(matched),
      Instruction::I32Eqz,
      Instruction::LocalGet(norm_len),
      Instruction::LocalGet(path_len),
      Instruction::I32LeU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(norm_len),
      Instruction::LocalGet(path_len),
      Instruction::I32Eq,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(1),
      Instruction::Else,
      Instruction::LocalGet(path_data),
      Instruction::LocalGet(norm_len),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::End,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(matched),
      Instruction::I32Const(0),
      Instruction::LocalSet(cmp_idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(cmp_idx),
      Instruction::LocalGet(norm_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(path_data),
      Instruction::LocalGet(cmp_idx),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalGet(name_buf),
      Instruction::LocalGet(name_start),
      Instruction::I32Add,
      Instruction::LocalGet(cmp_idx),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(matched),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(cmp_idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(cmp_idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(norm_len),
      Instruction::LocalSet(rank),
      Instruction::LocalGet(norm_len),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(scratch),
      Instruction::I32Const(8),
      Instruction::I32Add,
      Instruction::LocalSet(cand_rel_ptr),
      Instruction::I32Const(1),
      Instruction::LocalSet(cand_rel_len),
      Instruction::Else,
      Instruction::LocalGet(path_data),
      Instruction::LocalGet(norm_len),
      Instruction::I32Add,
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(cand_rel_ptr),
      Instruction::LocalGet(path_len),
      Instruction::LocalGet(norm_len),
      Instruction::I32Sub,
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalSet(cand_rel_len),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(matched),
      Instruction::LocalGet(rank),
      Instruction::LocalGet(best_prefix),
      Instruction::I32GtS,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(rank),
      Instruction::LocalSet(best_prefix),
      Instruction::LocalGet(fd),
      Instruction::LocalSet(best_fd),
      Instruction::LocalGet(cand_rel_ptr),
      Instruction::LocalSet(best_rel_ptr),
      Instruction::LocalGet(cand_rel_len),
      Instruction::LocalSet(best_rel_len),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(fd),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(fd),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(best_fd),
      Instruction::I32Const(0),
      Instruction::I32LtS,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(-1),
      Instruction::Else,
      Instruction::LocalGet(best_fd),
      Instruction::I32Const(0),
      Instruction::LocalGet(best_rel_ptr),
      Instruction::LocalGet(best_rel_len),
      Instruction::LocalGet(1),
      Instruction::LocalGet(2),
      Instruction::LocalGet(2),
      Instruction::I32Const(0),
      Instruction::LocalGet(scratch),
      Instruction::Call(path_open_idx),
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(-1),
      Instruction::Else,
      Instruction::LocalGet(scratch),
      Instruction::I32Load(mem_i32(0)),
      Instruction::End,
      Instruction::End,
      Instruction::LocalSet(out_fd),
      Instruction::LocalGet(scratch),
      Instruction::I32Const(SCRATCH_BYTES),
      Instruction::Call(free_idx),
      Instruction::LocalGet(out_fd),
    ]);
    b.finish()
  }

  /// Bounded WASI Preview 1 directory listing & recursive walk (`(path_str, err_str, recursive, wrap_fs_path) -> Result`).
  fn build_preview1_fs_read_dir_fn(&self, env: &CompileEnv<'_>) -> Function {
    const WASI_DIR_ENTRY_LIMIT: i32 = 4096;
    const WASI_DIR_NAME_LIMIT: i32 = 4096;
    const WASI_DIR_PATH_BYTES_LIMIT: i32 = 4 * 1024 * 1024;
    const WASI_DIR_MAX_WALK_DEPTH: i32 = 64;
    const WASI_DIR_BUFFER_SIZE: i32 = 64 * 1024;

    let open_idx = self.fn_preview1_open_path.expect("preview1_open_path");
    let readdir_idx = self.preview1_fd_readdir_idx.expect("fd_readdir");
    let close_idx = self.preview1_fd_close_idx.expect("fd_close");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");

    let fsp_layout = self.fs_path_layout.as_ref().expect("FsPath layout");
    let res_fsp_layout = self
      .res_list_fs_path_string_layout
      .as_ref()
      .expect("Result<List<FsPath>, String> layout");
    let res_str_layout = self
      .res_list_string_string_layout
      .as_ref()
      .expect("Result<List<String>, String> layout");
    let fsp_ok_idx = res_fsp_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let fsp_err_idx = res_fsp_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let str_ok_idx = res_str_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let str_err_idx = res_str_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    let mut b = RawFnBuilder::new(4);
    let path_len = b.i32();
    let list_ptr = b.i32();
    let queue_bytes = b.i32();
    let queue = b.i32();
    let q_head = b.i32();
    let q_tail = b.i32();
    let cur_path = b.i32();
    let cur_depth = b.i32();
    let separator_len = b.i32();
    let dir_buf = b.i32();
    let used_ptr = b.i32();
    let fd = b.i32();
    let count = b.i32();
    let total_path_bytes = b.i32();
    let valid = b.i32();
    let cookie = b.i64();
    let page_cookie = b.i64();
    let next_cookie = b.i64();
    let used = b.i32();
    let offset = b.i32();
    let remaining = b.i32();
    let complete = b.i32();
    let truncated = b.i32();
    let entry = b.i32();
    let entry_type = b.i32();
    let name = b.i32();
    let name_len = b.i32();
    let entry_valid = b.i32();
    let name_index = b.i32();
    let name_byte = b.i32();
    let skip = b.i32();
    let new_len = b.i32();
    let aligned = b.i32();
    let size_tag = b.i32();
    let child_str = b.i32();
    let insert_at = b.i32();
    let prev_str = b.i32();
    let len_a = b.i32();
    let len_b = b.i32();
    let min_len = b.i32();
    let cmp_ge = b.i32();
    let ci = b.i32();
    let ba = b.i32();
    let bb = b.i32();
    let wi = b.i32();
    let fsp_ptr = b.i32();
    let res_ptr = b.i32();
    let res_hdr = b.i32();
    let res_ok = b.i32();
    let res_err = b.i32();

    let unaligned_i64 = MemArg {
      offset: 0,
      align: 0,
      memory_index: 0,
    };
    let unaligned_namlen = MemArg {
      offset: 16,
      align: 0,
      memory_index: 0,
    };

    b.extend([
      Instruction::I32Const(res_fsp_layout.kind_and_size),
      Instruction::I32Const(res_str_layout.kind_and_size),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_hdr),
      Instruction::I32Const(fsp_ok_idx),
      Instruction::I32Const(str_ok_idx),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_ok),
      Instruction::I32Const(fsp_err_idx),
      Instruction::I32Const(str_err_idx),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_err),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(path_len),
      Instruction::I32Eqz,
      Instruction::LocalGet(path_len),
      Instruction::I32Const(WASI_DIR_PATH_BYTES_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(res_fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_err),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(res_ptr),
      Instruction::Return,
      Instruction::End,
      // Empty Perceus DESC_LIST_HEAP (16 bytes).
      Instruction::I32Const(16),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(list_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const((16 << 16) | DESC_LIST_HEAP),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(12)),
      Instruction::I32Const((WASI_DIR_ENTRY_LIMIT + 1) * 8),
      Instruction::I32Const(8),
      Instruction::LocalGet(2),
      Instruction::Select,
      Instruction::LocalSet(queue_bytes),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::LocalGet(queue_bytes),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(queue),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(WASI_DIR_BUFFER_SIZE),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(dir_buf),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(used_ptr),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(0),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(queue),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
      Instruction::I32Const(0),
      Instruction::LocalSet(q_head),
      Instruction::I32Const(1),
      Instruction::LocalSet(q_tail),
      Instruction::I32Const(0),
      Instruction::LocalSet(count),
      Instruction::I32Const(0),
      Instruction::LocalSet(total_path_bytes),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::LocalGet(q_head),
      Instruction::LocalGet(q_tail),
      Instruction::I32GeU,
      Instruction::I32Or,
      Instruction::BrIf(1),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(cur_path),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(cur_depth),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_head),
      Instruction::LocalGet(cur_path),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_len),
      Instruction::I32Const(1),
      Instruction::LocalSet(separator_len),
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(11),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(separator_len),
      Instruction::End,
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(2),           // OFLAGS_DIRECTORY
      Instruction::I64Const(1_i64 << 14), // RIGHTS_FD_READDIR
      Instruction::Call(open_idx),
      Instruction::LocalTee(fd),
      Instruction::I32Const(0),
      Instruction::I32LtS,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::I64Const(0),
      Instruction::LocalSet(cookie),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(cookie),
      Instruction::LocalSet(page_cookie),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(dir_buf),
      Instruction::I32Const(WASI_DIR_BUFFER_SIZE),
      Instruction::LocalGet(cookie),
      Instruction::LocalGet(used_ptr),
      Instruction::Call(readdir_idx),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(used_ptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalTee(used),
      Instruction::I32Const(WASI_DIR_BUFFER_SIZE),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(used),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::I32Const(0),
      Instruction::LocalSet(offset),
      Instruction::I32Const(0),
      Instruction::LocalSet(complete),
      Instruction::I32Const(0),
      Instruction::LocalSet(truncated),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(used),
      Instruction::I32GeU,
      Instruction::I32Or,
      Instruction::BrIf(1),
      Instruction::LocalGet(used),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::LocalTee(remaining),
      Instruction::I32Const(24),
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(truncated),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(dir_buf),
      Instruction::LocalGet(offset),
      Instruction::I32Add,
      Instruction::LocalTee(entry),
      Instruction::I64Load(unaligned_i64),
      Instruction::LocalSet(next_cookie),
      Instruction::LocalGet(entry),
      Instruction::I32Load(unaligned_namlen),
      Instruction::LocalTee(name_len),
      Instruction::I32Eqz,
      Instruction::LocalGet(name_len),
      Instruction::I32Const(WASI_DIR_NAME_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(remaining),
      Instruction::I32Const(24),
      Instruction::LocalGet(name_len),
      Instruction::I32Add,
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(truncated),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(next_cookie),
      Instruction::LocalGet(cookie),
      Instruction::I64Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(entry),
      Instruction::I32Load8U(mem_u8(20)),
      Instruction::LocalSet(entry_type),
      Instruction::LocalGet(entry),
      Instruction::I32Const(24),
      Instruction::I32Add,
      Instruction::LocalTee(name),
      Instruction::LocalGet(name_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::LocalSet(entry_valid),
      Instruction::I32Const(0),
      Instruction::LocalSet(name_index),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(name_index),
      Instruction::LocalGet(name_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_index),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalTee(name_byte),
      Instruction::I32Eqz,
      Instruction::LocalGet(name_byte),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(name_index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(name_index),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entry_valid),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::LocalSet(skip),
      Instruction::LocalGet(name_len),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::LocalSet(skip),
      Instruction::End,
      Instruction::LocalGet(name_len),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(1)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::LocalSet(skip),
      Instruction::End,
      Instruction::LocalGet(skip),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::I32Const(WASI_DIR_ENTRY_LIMIT),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(path_len),
      Instruction::LocalGet(separator_len),
      Instruction::I32Add,
      Instruction::LocalGet(name_len),
      Instruction::I32Add,
      Instruction::LocalTee(new_len),
      Instruction::LocalGet(total_path_bytes),
      Instruction::I32Add,
      Instruction::LocalTee(total_path_bytes),
      Instruction::I32Const(WASI_DIR_PATH_BYTES_LIMIT),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(new_len),
      Instruction::I32Const(12 + 7),
      Instruction::I32Add,
      Instruction::I32Const(!7),
      Instruction::I32And,
      Instruction::LocalTee(aligned),
      Instruction::I32Const(MIN_ALLOC_BYTES),
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(MIN_ALLOC_BYTES),
      Instruction::LocalSet(aligned),
      Instruction::End,
      Instruction::LocalGet(aligned),
      Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
      Instruction::LocalGet(aligned),
      Instruction::I32Const(FREE_LIST_MAX_BYTES),
      Instruction::I32LtU,
      Instruction::Select,
      Instruction::LocalSet(size_tag),
      Instruction::LocalGet(aligned),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(child_str),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(child_str),
      Instruction::LocalGet(size_tag),
      Instruction::I32Const(16),
      Instruction::I32Shl,
      Instruction::I32Const(DESC_STRING),
      Instruction::I32Or,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(child_str),
      Instruction::LocalGet(new_len),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
      Instruction::LocalGet(separator_len),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Store8(mem_u8(0)),
      Instruction::End,
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::LocalGet(separator_len),
      Instruction::I32Add,
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_len),
      Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(DESC_LIST_HEAP),
      Instruction::Call(env.import_offset + FN_LIST_PREPARE_APPEND),
      Instruction::LocalSet(list_ptr),
      Instruction::LocalGet(count),
      Instruction::LocalSet(insert_at),
      Instruction::LocalGet(new_len),
      Instruction::LocalSet(len_a),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(insert_at),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(insert_at),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(16)),
      Instruction::LocalTee(prev_str),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(len_b),
      Instruction::LocalGet(len_a),
      Instruction::LocalGet(len_b),
      Instruction::LocalGet(len_a),
      Instruction::I32LtU,
      Instruction::Select,
      Instruction::LocalSet(min_len),
      Instruction::LocalGet(len_a),
      Instruction::LocalGet(len_b),
      Instruction::I32GeU,
      Instruction::LocalSet(cmp_ge),
      Instruction::I32Const(0),
      Instruction::LocalSet(ci),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(ci),
      Instruction::LocalGet(min_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(child_str),
      Instruction::LocalGet(ci),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(12)),
      Instruction::LocalSet(ba),
      Instruction::LocalGet(prev_str),
      Instruction::LocalGet(ci),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(12)),
      Instruction::LocalTee(bb),
      Instruction::LocalGet(ba),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(ba),
      Instruction::LocalGet(bb),
      Instruction::I32GtU,
      Instruction::LocalSet(cmp_ge),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(ci),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(ci),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(cmp_ge),
      Instruction::BrIf(1),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(insert_at),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(prev_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(insert_at),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalSet(insert_at),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(insert_at),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(child_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(count),
      // Preview 1 Filetype::Directory == 3; symbolic links (7) are never recursed into.
      Instruction::LocalGet(2),
      Instruction::LocalGet(entry_type),
      Instruction::I32Const(3),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cur_depth),
      Instruction::I32Const(WASI_DIR_MAX_WALK_DEPTH),
      Instruction::I32GeU,
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(WASI_DIR_ENTRY_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(child_str),
      Instruction::Call(env.import_offset + FN_RC_DUP),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalGet(child_str),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalGet(cur_depth),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_tail),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(next_cookie),
      Instruction::LocalSet(cookie),
      Instruction::LocalGet(complete),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(complete),
      Instruction::LocalGet(offset),
      Instruction::I32Const(24),
      Instruction::I32Add,
      Instruction::LocalGet(name_len),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(truncated),
      Instruction::LocalGet(used),
      Instruction::I32Const(WASI_DIR_BUFFER_SIZE),
      Instruction::I32LtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(used),
      Instruction::I32Const(WASI_DIR_BUFFER_SIZE),
      Instruction::I32LtU,
      Instruction::BrIf(1),
      Instruction::LocalGet(complete),
      Instruction::I32Eqz,
      Instruction::LocalGet(cookie),
      Instruction::LocalGet(page_cookie),
      Instruction::I64Eq,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(fd),
      Instruction::Call(close_idx),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(cur_path),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      // Drain unpopped queue entries and free scratch buffers.
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(q_head),
      Instruction::LocalGet(q_tail),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_head),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(queue),
      Instruction::LocalGet(queue_bytes),
      Instruction::Call(free_idx),
      Instruction::LocalGet(dir_buf),
      Instruction::I32Const(WASI_DIR_BUFFER_SIZE),
      Instruction::Call(free_idx),
      Instruction::LocalGet(used_ptr),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      // Package Result<List<FsPath|String>, String>.
      Instruction::I32Const(res_fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(wi),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(wi),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::I32Const(fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(fsp_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(fsp_ptr),
      Instruction::I32Const(fsp_layout.kind_and_size),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(fsp_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(wi),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(16)),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(wi),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(fsp_ptr),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(wi),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(wi),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_ok),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::LocalGet(list_ptr),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_err),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// Bounded WASI 0.3.1 directory listing & recursive walk (`(path_str, err_str, recursive, wrap_fs_path) -> Result`).
  /// Consumes both `path_str` and `err_str`, enforces max depth 64 without following symlinks,
  /// skips `.` and `..`, sorts entries lexicographically by UTF-8 bytes, and frees all CABI allocations.
  fn build_wasi_03_fs_read_dir_fn(&self, env: &CompileEnv<'_>) -> Function {
    const WASI_DIR_ENTRY_LIMIT: i32 = 4096;
    const WASI_DIR_NAME_LIMIT: i32 = 4096;
    const WASI_DIR_PATH_BYTES_LIMIT: i32 = 4 * 1024 * 1024;
    const WASI_DIR_MAX_WALK_DEPTH: i32 = 64;
    const BATCH_ENTRIES: i32 = 16;
    const BATCH_BYTES: i32 = BATCH_ENTRIES * 24;

    let ft = "wasi:filesystem/types@0.3.1";
    let open_idx = self.fn_fs_open_at.expect("fs_open_at");
    let read_dir_idx = self.imp(ft, "[method]descriptor.read-directory");
    let stream_read_idx = self.imp(ft, "[async-lower][stream-read-0][method]descriptor.read-directory");
    let stream_drop_idx = self.imp(ft, "[stream-drop-readable-0][method]descriptor.read-directory");
    let future_read_idx = self.imp(ft, "[future-read-1][method]descriptor.read-directory");
    let future_drop_idx = self.imp(ft, "[future-drop-readable-1][method]descriptor.read-directory");
    let drop_desc_idx = self.imp(ft, "[resource-drop]descriptor");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");

    let fsp_layout = self.fs_path_layout.as_ref().expect("FsPath layout");
    let res_fsp_layout = self
      .res_list_fs_path_string_layout
      .as_ref()
      .expect("Result<List<FsPath>, String> layout");
    let res_str_layout = self
      .res_list_string_string_layout
      .as_ref()
      .expect("Result<List<String>, String> layout");
    let fsp_ok_idx = res_fsp_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let fsp_err_idx = res_fsp_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let str_ok_idx = res_str_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let str_err_idx = res_str_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    // params: 0 = path_str, 1 = err_str, 2 = recursive (0/1), 3 = wrap_fs_path (0/1)
    let mut b = RawFnBuilder::new(4);
    let path_len = b.i32();
    let list_ptr = b.i32();
    let queue_bytes = b.i32();
    let queue = b.i32();
    let q_head = b.i32();
    let q_tail = b.i32();
    let cur_path = b.i32();
    let cur_depth = b.i32();
    let separator_len = b.i32();
    let opened = b.i32();
    let pair = b.i32();
    let entries = b.i32();
    let future_result = b.i32();
    let event = b.i32();
    let fd = b.i32();
    let stream = b.i32();
    let future = b.i32();
    let ws = b.i32();
    let count = b.i32();
    let total_path_bytes = b.i32();
    let done = b.i32();
    let valid = b.i32();
    let status = b.i32();
    let kind = b.i32();
    let progress = b.i32();
    let entry_idx = b.i32();
    let entry = b.i32();
    let entry_type = b.i32();
    let name = b.i32();
    let name_len = b.i32();
    let entry_valid = b.i32();
    let name_index = b.i32();
    let name_byte = b.i32();
    let skip = b.i32();
    let new_len = b.i32();
    let aligned = b.i32();
    let size_tag = b.i32();
    let child_str = b.i32();
    let len_a = b.i32();
    let len_b = b.i32();
    let min_len = b.i32();
    let cmp_ge = b.i32();
    let ci = b.i32();
    let ba = b.i32();
    let bb = b.i32();
    let stream_owned = b.i32();
    let future_status = b.i32();
    let wi = b.i32();
    let fsp_ptr = b.i32();
    let res_ptr = b.i32();
    let res_hdr = b.i32();
    let res_ok = b.i32();
    let res_err = b.i32();

    // Select Result<List<FsPath>, String> vs Result<List<String>, String> metadata.
    b.extend([
      Instruction::I32Const(res_fsp_layout.kind_and_size),
      Instruction::I32Const(res_str_layout.kind_and_size),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_hdr),
      Instruction::I32Const(fsp_ok_idx),
      Instruction::I32Const(str_ok_idx),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_ok),
      Instruction::I32Const(fsp_err_idx),
      Instruction::I32Const(str_err_idx),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_err),
    ]);

    // Reject empty or oversized root path immediately.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(path_len),
      Instruction::I32Eqz,
      Instruction::LocalGet(path_len),
      Instruction::I32Const(WASI_DIR_PATH_BYTES_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(res_fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_err),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(res_ptr),
      Instruction::Return,
      Instruction::End,
    ]);

    // Allocate empty Perceus DESC_LIST_HEAP (16 bytes, count = 0).
    b.extend([
      Instruction::I32Const(16),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(list_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const((16 << 16) | DESC_LIST_HEAP),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(12)),
      Instruction::I32Const((WASI_DIR_ENTRY_LIMIT + 1) * 8),
      Instruction::I32Const(8),
      Instruction::LocalGet(2),
      Instruction::Select,
      Instruction::LocalSet(queue_bytes),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::LocalGet(queue_bytes),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(queue),
    ]);
    for (sz, align, loc) in [
      (12, 4, opened),
      (8, 4, pair),
      (BATCH_BYTES, 4, entries),
      (32, 4, future_result),
      (8, 8, event),
    ] {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(align),
        Instruction::I32Const(sz),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(loc),
      ]);
    }

    // Seed BFS queue[0] = (path_str, depth=0), transferring caller's ownership of path_str.
    b.extend([
      Instruction::LocalGet(queue),
      Instruction::LocalGet(0),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(queue),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
      Instruction::I32Const(0),
      Instruction::LocalSet(q_head),
      Instruction::I32Const(1),
      Instruction::LocalSet(q_tail),
      Instruction::I32Const(0),
      Instruction::LocalSet(count),
      Instruction::I32Const(0),
      Instruction::LocalSet(total_path_bytes),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::LocalGet(q_head),
      Instruction::LocalGet(q_tail),
      Instruction::I32GeU,
      Instruction::I32Or,
      Instruction::BrIf(1),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(cur_path),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(cur_depth),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_head),
      Instruction::LocalGet(cur_path),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_len),
      Instruction::I32Const(1),
      Instruction::LocalSet(separator_len),
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(11),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(separator_len),
      Instruction::End,
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(2), // open-flags::directory
      Instruction::I32Const(1), // descriptor-flags::read
      Instruction::LocalGet(opened),
      Instruction::Call(open_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(opened),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalTee(fd),
      Instruction::LocalGet(pair),
      Instruction::Call(read_dir_idx),
      Instruction::LocalGet(pair),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(stream),
      Instruction::LocalGet(pair),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(future),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::I32Const(0),
      Instruction::LocalSet(done),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(done),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::BrIf(1),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(entries),
      Instruction::I32Const(BATCH_ENTRIES),
      Instruction::Call(stream_read_idx),
      Instruction::LocalTee(status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(stream),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(status),
      Instruction::LocalGet(stream),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::LocalSet(kind),
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(progress),
      Instruction::I32Const(BATCH_ENTRIES),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(entry_idx),
      Instruction::LocalGet(progress),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(entry_idx),
      Instruction::I32Const(24),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalTee(entry),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalTee(entry_type),
      Instruction::I32Const(7),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entry),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(12)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(16)),
      Instruction::LocalSet(name),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(20)),
      Instruction::LocalSet(name_len),
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(entry_valid),
      Instruction::LocalGet(name_len),
      Instruction::I32Eqz,
      Instruction::LocalGet(name_len),
      Instruction::I32Const(WASI_DIR_NAME_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_valid),
      Instruction::Else,
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_valid),
      Instruction::Else,
      Instruction::I32Const(0),
      Instruction::LocalSet(name_index),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(name_index),
      Instruction::LocalGet(name_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_index),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalTee(name_byte),
      Instruction::I32Eqz,
      Instruction::LocalGet(name_byte),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(name_index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(name_index),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entry_valid),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::I32Const(0),
      Instruction::LocalSet(skip),
      Instruction::LocalGet(name_len),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::LocalSet(skip),
      Instruction::End,
      Instruction::LocalGet(name_len),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(1)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::LocalSet(skip),
      Instruction::End,
      Instruction::LocalGet(skip),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::I32Const(WASI_DIR_ENTRY_LIMIT),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(path_len),
      Instruction::LocalGet(separator_len),
      Instruction::I32Add,
      Instruction::LocalGet(name_len),
      Instruction::I32Add,
      Instruction::LocalTee(new_len),
      Instruction::LocalGet(total_path_bytes),
      Instruction::I32Add,
      Instruction::LocalTee(total_path_bytes),
      Instruction::I32Const(WASI_DIR_PATH_BYTES_LIMIT),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      // Allocate Perceus DESC_STRING `child_str` for `cur_path[/]name`.
      Instruction::LocalGet(new_len),
      Instruction::I32Const(12 + 7),
      Instruction::I32Add,
      Instruction::I32Const(!7),
      Instruction::I32And,
      Instruction::LocalTee(aligned),
      Instruction::I32Const(MIN_ALLOC_BYTES),
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(MIN_ALLOC_BYTES),
      Instruction::LocalSet(aligned),
      Instruction::End,
      Instruction::LocalGet(aligned),
      Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
      Instruction::LocalGet(aligned),
      Instruction::I32Const(FREE_LIST_MAX_BYTES),
      Instruction::I32LtU,
      Instruction::Select,
      Instruction::LocalSet(size_tag),
      Instruction::LocalGet(aligned),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(child_str),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(child_str),
      Instruction::LocalGet(size_tag),
      Instruction::I32Const(16),
      Instruction::I32Shl,
      Instruction::I32Const(DESC_STRING),
      Instruction::I32Or,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(child_str),
      Instruction::LocalGet(new_len),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
      Instruction::LocalGet(separator_len),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Store8(mem_u8(0)),
      Instruction::End,
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::LocalGet(separator_len),
      Instruction::I32Add,
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_len),
      Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
      // Append `child_str` to `list_ptr`; sort once in O(n log n) after traversal completes.
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(DESC_LIST_HEAP),
      Instruction::Call(env.import_offset + FN_LIST_PREPARE_APPEND),
      Instruction::LocalSet(list_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(count),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(child_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(count),
      // Enqueue genuine subdirectories (descriptor-type::directory == 2) only; never follow symlinks (4).
      Instruction::LocalGet(2),
      Instruction::LocalGet(entry_type),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cur_depth),
      Instruction::I32Const(WASI_DIR_MAX_WALK_DEPTH),
      Instruction::I32GeU,
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(WASI_DIR_ENTRY_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(child_str),
      Instruction::Call(env.import_offset + FN_RC_DUP),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalGet(child_str),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalGet(cur_depth),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_tail),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(entry_idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(entry_idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(done),
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(kind),
      Instruction::I32Eqz,
      Instruction::LocalGet(progress),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::I32Or,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Ne,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop_idx),
      Instruction::End,
      Instruction::LocalGet(valid),
      Instruction::LocalSet(stream_owned),
      Instruction::LocalGet(future),
      Instruction::LocalGet(future_result),
      Instruction::Call(future_read_idx),
      Instruction::LocalTee(future_status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(4),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(future),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(future_status),
      Instruction::LocalGet(future),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(future_status),
      Instruction::I32Eqz,
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::LocalGet(valid),
      Instruction::I32And,
      Instruction::LocalGet(done),
      Instruction::I32And,
      Instruction::LocalSet(valid),
      Instruction::LocalGet(future_status),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Const(36),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(8)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load(mem_i32(12)),
      Instruction::LocalGet(future_result),
      Instruction::I32Load(mem_i32(16)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(stream_owned),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop_idx),
      Instruction::End,
      Instruction::LocalGet(future),
      Instruction::Call(future_drop_idx),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::LocalGet(fd),
      Instruction::Call(drop_desc_idx),
      Instruction::End,
      Instruction::LocalGet(cur_path),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
    ]);

    // Drain any remaining unpopped queue strings and free all CABI buffers.
    b.extend([
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(q_head),
      Instruction::LocalGet(q_tail),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_head),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(queue),
      Instruction::LocalGet(queue_bytes),
      Instruction::Call(free_idx),
      Instruction::LocalGet(opened),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(pair),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(entries),
      Instruction::I32Const(BATCH_BYTES),
      Instruction::Call(free_idx),
      Instruction::LocalGet(future_result),
      Instruction::I32Const(32),
      Instruction::Call(free_idx),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
    ]);

    // Finalize Result<List<FsPath|String>, String>.
    // Sort entries once in-place with O(n log n) heapsort before optional FsPath wrapping.
    let heap_start = b.i32();
    let heap_len = b.i32();
    let heap_root = b.i32();
    let heap_left = b.i32();
    let heap_right = b.i32();
    let heap_largest = b.i32();
    let heap_largest_str = b.i32();
    let heap_cand_str = b.i32();
    let heap_swap_tmp = b.i32();

    let emit_str_gt = |b: &mut RawFnBuilder, str_a: u32, str_b: u32| {
      b.extend([
        Instruction::LocalGet(str_a),
        Instruction::I32Load(mem_i32(8)),
        Instruction::LocalSet(len_a),
        Instruction::LocalGet(str_b),
        Instruction::I32Load(mem_i32(8)),
        Instruction::LocalTee(len_b),
        Instruction::LocalGet(len_a),
        Instruction::LocalGet(len_b),
        Instruction::LocalGet(len_a),
        Instruction::I32LtU,
        Instruction::Select,
        Instruction::LocalSet(min_len),
        Instruction::LocalGet(len_a),
        Instruction::LocalGet(len_b),
        Instruction::I32GtU,
        Instruction::LocalSet(cmp_ge),
        Instruction::I32Const(0),
        Instruction::LocalSet(ci),
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(ci),
        Instruction::LocalGet(min_len),
        Instruction::I32GeU,
        Instruction::BrIf(1),
        Instruction::LocalGet(str_a),
        Instruction::LocalGet(ci),
        Instruction::I32Add,
        Instruction::I32Load8U(mem_u8(12)),
        Instruction::LocalSet(ba),
        Instruction::LocalGet(str_b),
        Instruction::LocalGet(ci),
        Instruction::I32Add,
        Instruction::I32Load8U(mem_u8(12)),
        Instruction::LocalTee(bb),
        Instruction::LocalGet(ba),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(ba),
        Instruction::LocalGet(bb),
        Instruction::I32GtU,
        Instruction::LocalSet(cmp_ge),
        Instruction::Br(2),
        Instruction::End,
        Instruction::LocalGet(ci),
        Instruction::I32Const(1),
        Instruction::I32Add,
        Instruction::LocalSet(ci),
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
      ]);
    };

    let emit_sift_down = |b: &mut RawFnBuilder| {
      b.extend([
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(heap_root),
        Instruction::I32Const(1),
        Instruction::I32Shl,
        Instruction::I32Const(1),
        Instruction::I32Add,
        Instruction::LocalTee(heap_left),
        Instruction::LocalGet(heap_len),
        Instruction::I32GeU,
        Instruction::BrIf(1),
        Instruction::LocalGet(heap_root),
        Instruction::LocalSet(heap_largest),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_root),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::I32Load(mem_i32(16)),
        Instruction::LocalSet(heap_largest_str),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_left),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::I32Load(mem_i32(16)),
        Instruction::LocalSet(heap_cand_str),
      ]);
      emit_str_gt(b, heap_cand_str, heap_largest_str);
      b.extend([
        Instruction::LocalGet(cmp_ge),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(heap_left),
        Instruction::LocalSet(heap_largest),
        Instruction::LocalGet(heap_cand_str),
        Instruction::LocalSet(heap_largest_str),
        Instruction::End,
        Instruction::LocalGet(heap_left),
        Instruction::I32Const(1),
        Instruction::I32Add,
        Instruction::LocalTee(heap_right),
        Instruction::LocalGet(heap_len),
        Instruction::I32LtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_right),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::I32Load(mem_i32(16)),
        Instruction::LocalSet(heap_cand_str),
      ]);
      emit_str_gt(b, heap_cand_str, heap_largest_str);
      b.extend([
        Instruction::LocalGet(cmp_ge),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(heap_right),
        Instruction::LocalSet(heap_largest),
        Instruction::LocalGet(heap_cand_str),
        Instruction::LocalSet(heap_largest_str),
        Instruction::End,
        Instruction::End,
        Instruction::LocalGet(heap_largest),
        Instruction::LocalGet(heap_root),
        Instruction::I32Eq,
        Instruction::BrIf(1),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_root),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::I32Load(mem_i32(16)),
        Instruction::LocalSet(heap_swap_tmp),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_root),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::LocalGet(heap_largest_str),
        Instruction::I32Store(mem_i32(16)),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_largest),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::LocalGet(heap_swap_tmp),
        Instruction::I32Store(mem_i32(16)),
        Instruction::LocalGet(heap_largest),
        Instruction::LocalSet(heap_root),
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
      ]);
    };

    b.extend([
      Instruction::I32Const(res_fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::LocalSet(heap_len),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32ShrU,
      Instruction::LocalSet(heap_start),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(heap_start),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(heap_start),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalTee(heap_start),
      Instruction::LocalSet(heap_root),
    ]);
    emit_sift_down(&mut b);
    b.extend([
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalSet(heap_len),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(heap_len),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Load(mem_i32(16)),
      Instruction::LocalSet(heap_swap_tmp),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(heap_len),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(16)),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(heap_len),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(heap_swap_tmp),
      Instruction::I32Store(mem_i32(16)),
      Instruction::I32Const(0),
      Instruction::LocalSet(heap_root),
    ]);
    emit_sift_down(&mut b);
    b.extend([
      Instruction::LocalGet(heap_len),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalSet(heap_len),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(3),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(wi),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(wi),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::I32Const(fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(fsp_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(fsp_ptr),
      Instruction::I32Const(fsp_layout.kind_and_size),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(fsp_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(wi),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(16)),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(wi),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(fsp_ptr),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(wi),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(wi),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_ok),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::LocalGet(list_ptr),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_err),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  fn build_wasi_03_cli_run_fn(
    &self,
    import_offset: u32,
    init_globals_func_idx: Option<u32>,
    entry_func_idx: u32,
    entry_ret_is_heap: bool,
    is_async: bool,
  ) -> Function {
    let mut b = RawFnBuilder::new(0);
    if let Some(init_idx) = init_globals_func_idx {
      b.emit(Instruction::Call(init_idx));
    }
    b.emit(Instruction::Call(entry_func_idx));
    if entry_ret_is_heap {
      b.emit(Instruction::Call(import_offset + FN_RC_DROP));
    } else {
      b.emit(Instruction::Drop);
    }
    if is_async {
      let task_ret = self.imp("[export]wasi:cli/run@0.3.1", "[task-return]run");
      b.emit(Instruction::I32Const(0));
      b.emit(Instruction::Call(task_ret));
    } else {
      b.emit(Instruction::I32Const(0));
    }
    b.finish()
  }
}

/// Return byte offset after matching preopen prefix, or `-1` for a denied path.
/// Param 0 = Perceus `DESC_STRING` (`len` at `+8`, UTF-8 bytes at `+12`), Param 1 = `name_ptr`, Param 2 = `name_len`.
fn build_wasi_03_route_path_fn() -> Function {
  let mut b = RawFnBuilder::new(3);
  let path_data = b.i32();
  let path_len = b.i32();
  let index = b.i32();
  let segment_start = b.i32();
  let byte = b.i32();
  let name_ptr = b.i32();
  let name_len = b.i32();

  b.extend([
    Instruction::LocalGet(0),
    Instruction::I32Load(mem_i32(8)),
    Instruction::LocalTee(path_len),
    Instruction::I32Eqz,
    Instruction::LocalGet(path_len),
    Instruction::I32Const(WASI_GUEST_PATH_LIMIT),
    Instruction::I32GtU,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(-1),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(12),
    Instruction::I32Add,
    Instruction::LocalTee(path_data),
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::I32Const(b'/' as i32),
    Instruction::I32Eq,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(-1),
    Instruction::Return,
    Instruction::End,
    // Reject NUL bytes and `..` segments.
    Instruction::I32Const(0),
    Instruction::LocalSet(index),
    Instruction::I32Const(0),
    Instruction::LocalSet(segment_start),
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(index),
    Instruction::LocalGet(path_len),
    Instruction::I32GtU,
    Instruction::BrIf(1),
    Instruction::LocalGet(index),
    Instruction::LocalGet(path_len),
    Instruction::I32Eq,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::I32Const(b'/' as i32),
    Instruction::Else,
    Instruction::LocalGet(path_data),
    Instruction::LocalGet(index),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::End,
    Instruction::LocalTee(byte),
    Instruction::I32Eqz,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(-1),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(byte),
    Instruction::I32Const(b'/' as i32),
    Instruction::I32Eq,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(index),
    Instruction::LocalGet(segment_start),
    Instruction::I32Sub,
    Instruction::I32Const(2),
    Instruction::I32Eq,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(path_data),
    Instruction::LocalGet(segment_start),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::I32Const(b'.' as i32),
    Instruction::I32Eq,
    Instruction::LocalGet(path_data),
    Instruction::LocalGet(segment_start),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(1)),
    Instruction::I32Const(b'.' as i32),
    Instruction::I32Eq,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(-1),
    Instruction::Return,
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(index),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(segment_start),
    Instruction::End,
    Instruction::LocalGet(index),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(index),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(1),
    Instruction::LocalSet(name_ptr),
    Instruction::LocalGet(2),
    Instruction::LocalTee(name_len),
    Instruction::I32Eqz,
    Instruction::LocalGet(name_len),
    Instruction::I32Const(WASI_PREOPEN_NAME_LIMIT),
    Instruction::I32GtU,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(-1),
    Instruction::Return,
    Instruction::End,
    // Strip leading '/' on preopen mount name.
    Instruction::LocalGet(name_ptr),
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::I32Const(b'/' as i32),
    Instruction::I32Eq,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(name_ptr),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(name_ptr),
    Instruction::LocalGet(name_len),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::LocalSet(name_len),
    Instruction::End,
    // Strip trailing '/' on preopen mount name.
    Instruction::LocalGet(name_len),
    Instruction::I32Const(0),
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(name_ptr),
    Instruction::LocalGet(name_len),
    Instruction::I32Add,
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::I32Const(b'/' as i32),
    Instruction::I32Eq,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(name_len),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::LocalSet(name_len),
    Instruction::End,
    Instruction::End,
    // "." or "" (after stripping '/') matches root preopen at offset 0.
    Instruction::LocalGet(name_len),
    Instruction::I32Eqz,
    Instruction::LocalGet(name_len),
    Instruction::I32Const(1),
    Instruction::I32Eq,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(name_ptr),
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::I32Const(b'.' as i32),
    Instruction::I32Eq,
    Instruction::Else,
    Instruction::I32Const(0),
    Instruction::End,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    // Named preopen matches either exact `<name>` (returning `name_len`, so `rel_len == 0`)
    // or `<name>/...` (returning `name_len + 1`).
    Instruction::LocalGet(path_len),
    Instruction::LocalGet(name_len),
    Instruction::I32LtU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(-1),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(path_len),
    Instruction::LocalGet(name_len),
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(path_data),
    Instruction::LocalGet(name_len),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::I32Const(b'/' as i32),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(-1),
    Instruction::Return,
    Instruction::End,
    Instruction::End,
    Instruction::I32Const(0),
    Instruction::LocalSet(index),
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(index),
    Instruction::LocalGet(name_len),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(path_data),
    Instruction::LocalGet(index),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalGet(name_ptr),
    Instruction::LocalGet(index),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(-1),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(index),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(index),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(path_len),
    Instruction::LocalGet(name_len),
    Instruction::I32Eq,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(name_len),
    Instruction::Else,
    Instruction::LocalGet(name_len),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::End,
  ]);
  b.finish()
}

// ---------------------------------------------------------------------------
// WASI HTTP `wasi:http/proxy@0.2.12` Zero-Leak Handler & Helpers
// ---------------------------------------------------------------------------

impl ComponentModulePlan {
  /// Write `len` bytes from `ptr` to WASI 0.2 `output-stream` in `<= 4096`-byte chunks.
  fn build_http_write_all_fn(&self) -> Function {
    let blocking_write = self.imp("wasi:io/streams@0.2.12", "[method]output-stream.blocking-write-and-flush");
    let error_drop = self.imp("wasi:io/error@0.2.12", "[resource-drop]error");

    // params: 0 = stream, 1 = ptr, 2 = len, 3 = retptr
    let mut b = RawFnBuilder::new(4);
    let offset = b.i32();
    let remaining = b.i32();
    let chunk = b.i32();

    b.extend([
      Instruction::LocalGet(1),
      Instruction::LocalSet(offset),
      Instruction::LocalGet(2),
      Instruction::LocalSet(remaining),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(remaining),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(remaining),
      Instruction::I32Const(HTTP_WRITE_CHUNK_BYTES),
      Instruction::I32GtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(HTTP_WRITE_CHUNK_BYTES),
      Instruction::Else,
      Instruction::LocalGet(remaining),
      Instruction::End,
      Instruction::LocalSet(chunk),
      Instruction::LocalGet(0),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(chunk),
      Instruction::LocalGet(3),
      Instruction::Call(blocking_write),
      Instruction::LocalGet(3),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(8)),
      Instruction::Call(error_drop),
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(chunk),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::LocalGet(remaining),
      Instruction::LocalGet(chunk),
      Instruction::I32Sub,
      Instruction::LocalSet(remaining),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(0),
    ]);
    b.finish()
  }

  fn emit_http_finish_cleanup(&self, b: &mut RawFnBuilder, retptr: u32) {
    let free = self.fn_cabi_free.expect("cabi_free");
    let error_case = b.i32();
    // Canonical memory layout of wasi:http/types@0.2.12 result<(), error-code>.
    // Both variants are aligned to 8 because error-code can carry an option<u64>.
    b.extend([
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(8)),
      Instruction::LocalSet(error_case),
    ]);
    for (cases, option_offset, wrapped) in [
      // DNS rcode, trailer/header field names, transfer/content coding, or internal-error.
      ([1, 24, 27, 30, 31, 32, 38].as_slice(), 16, false),
      // TLS alert message follows option<u8>; request header size wraps the field payload.
      ([14].as_slice(), 20, false),
      ([22].as_slice(), 20, true),
    ] {
      b.extend([Instruction::I32Const(0)]);
      for &case in cases {
        b.extend([
          Instruction::LocalGet(error_case),
          Instruction::I32Const(case),
          Instruction::I32Eq,
          Instruction::I32Or,
        ]);
      }
      b.extend([Instruction::If(BlockType::Empty)]);
      if wrapped {
        b.extend([
          Instruction::LocalGet(retptr),
          Instruction::I32Load8U(mem_u8(16)),
          Instruction::If(BlockType::Empty),
        ]);
      }
      b.extend([
        Instruction::LocalGet(retptr),
        Instruction::I32Load8U(mem_u8(option_offset)),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(option_offset + 4)),
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(option_offset + 8)),
        Instruction::Call(free),
        Instruction::End,
      ]);
      if wrapped {
        b.extend([Instruction::End]);
      }
      b.extend([Instruction::End]);
    }
    b.extend([Instruction::End]);
  }

  /// Send a plain-text HTTP status + message via `response-outparam`.
  fn build_http_send_plain_fn(&self, env: &CompileEnv<'_>) -> Function {
    let ht = "wasi:http/types@0.2.12";
    let fields_new = self.imp(ht, "[constructor]fields");
    let fields_drop = self.imp(ht, "[resource-drop]fields");
    let fields_append = self.imp(ht, "[method]fields.append");
    let resp_new = self.imp(ht, "[constructor]outgoing-response");
    let resp_drop = self.imp(ht, "[resource-drop]outgoing-response");
    let resp_set_status = self.imp(ht, "[method]outgoing-response.set-status-code");
    let resp_body = self.imp(ht, "[method]outgoing-response.body");
    let body_drop = self.imp(ht, "[resource-drop]outgoing-body");
    let body_write = self.imp(ht, "[method]outgoing-body.write");
    let body_finish = self.imp(ht, "[static]outgoing-body.finish");
    let outparam_set = self.imp(ht, "[static]response-outparam.set");
    let stream_drop = self.imp("wasi:io/streams@0.2.12", "[resource-drop]output-stream");
    let write_all = self.fn_http_write_all.expect("http_write_all");

    let (ct_k_ptr, ct_k_len) = env.registry.lookup_string(HTTP_STATIC_CONTENT_TYPE_KEY);
    let (ct_v_ptr, ct_v_len) = env.registry.lookup_string(HTTP_STATIC_CONTENT_TYPE_TEXT_PLAIN);

    // params: 0 = response_out, 1 = status, 2 = msg_ptr, 3 = msg_len, 4 = retptr
    let mut b = RawFnBuilder::new(5);
    let fields = b.i32();
    let resp = b.i32();
    let body = b.i32();
    let stream = b.i32();
    let write_err = b.i32();

    b.extend([
      Instruction::Call(fields_new),
      Instruction::LocalTee(fields),
      Instruction::I32Const(ct_k_ptr),
      Instruction::I32Const(ct_k_len),
      Instruction::I32Const(ct_v_ptr),
      Instruction::I32Const(ct_v_len),
      Instruction::LocalGet(4),
      Instruction::Call(fields_append),
      Instruction::LocalGet(4),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(fields),
      Instruction::Call(fields_drop),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(fields),
      Instruction::Call(resp_new),
      Instruction::LocalTee(resp),
      Instruction::LocalGet(1),
      Instruction::Call(resp_set_status),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(resp),
      Instruction::Call(resp_drop),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(resp),
      Instruction::LocalGet(4),
      Instruction::Call(resp_body),
      Instruction::LocalGet(4),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(resp),
      Instruction::Call(resp_drop),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(4),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(body),
      Instruction::LocalGet(body),
      Instruction::LocalGet(4),
      Instruction::Call(body_write),
      Instruction::LocalGet(4),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(body),
      Instruction::Call(body_drop),
      Instruction::LocalGet(resp),
      Instruction::Call(resp_drop),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(4),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(stream),
      Instruction::LocalGet(0),
      Instruction::I32Const(0),
      Instruction::LocalGet(resp),
      Instruction::I32Const(0),
      Instruction::I64Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::Call(outparam_set),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(2),
      Instruction::LocalGet(3),
      Instruction::LocalGet(4),
      Instruction::Call(write_all),
      Instruction::LocalSet(write_err),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop),
      Instruction::LocalGet(write_err),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(body),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::LocalGet(4),
      Instruction::Call(body_finish),
    ]);
    self.emit_http_finish_cleanup(&mut b, 4);
    b.extend([
      Instruction::Else,
      Instruction::LocalGet(body),
      Instruction::Call(body_drop),
      Instruction::End,
    ]);
    b.finish()
  }

  /// Exported `"wasi:http/incoming-handler@0.2.12#handle" (req_handle: i32, resp_outparam: i32) -> ()`.
  ///
  /// Every host resource (`incoming-request`, `fields`, `incoming-body`, `input-stream`,
  /// `outgoing-response`, `outgoing-body`, `output-stream`, `io-error`), every CABI buffer,
  /// and both `HttpRequest` (consumed by `entry_fn`) and `Result<HttpResponse, String>`
  /// (`FN_RC_DROP`ped after zero-copy response streaming) are released before returning,
  /// guaranteeing `__perceus_live_allocs() == 0` across arbitrary request loops.
  fn build_http_incoming_handler_fn(&self, env: &CompileEnv<'_>, entry_func_idx: u32) -> Function {
    let ht = "wasi:http/types@0.2.12";
    let io_s = "wasi:io/streams@0.2.12";
    let req_drop = self.imp(ht, "[resource-drop]incoming-request");
    let req_method = self.imp(ht, "[method]incoming-request.method");
    let req_path = self.imp(ht, "[method]incoming-request.path-with-query");
    let req_headers = self.imp(ht, "[method]incoming-request.headers");
    let req_consume = self.imp(ht, "[method]incoming-request.consume");
    let in_body_drop = self.imp(ht, "[resource-drop]incoming-body");
    let in_body_stream = self.imp(ht, "[method]incoming-body.stream");
    let fields_new = self.imp(ht, "[constructor]fields");
    let fields_drop = self.imp(ht, "[resource-drop]fields");
    let fields_entries = self.imp(ht, "[method]fields.entries");
    let fields_append = self.imp(ht, "[method]fields.append");
    let resp_new = self.imp(ht, "[constructor]outgoing-response");
    let resp_drop = self.imp(ht, "[resource-drop]outgoing-response");
    let resp_set_status = self.imp(ht, "[method]outgoing-response.set-status-code");
    let resp_body = self.imp(ht, "[method]outgoing-response.body");
    let out_body_drop = self.imp(ht, "[resource-drop]outgoing-body");
    let out_body_write = self.imp(ht, "[method]outgoing-body.write");
    let out_body_finish = self.imp(ht, "[static]outgoing-body.finish");
    let outparam_set = self.imp(ht, "[static]response-outparam.set");
    let in_stream_read = self.imp(io_s, "[method]input-stream.blocking-read");
    let in_stream_drop = self.imp(io_s, "[resource-drop]input-stream");
    let out_stream_drop = self.imp(io_s, "[resource-drop]output-stream");
    let error_drop = self.imp("wasi:io/error@0.2.12", "[resource-drop]error");

    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");
    let write_all_idx = self.fn_http_write_all.expect("http_write_all");
    let send_plain_idx = self.fn_http_send_plain.expect("http_send_plain");

    let (slash_ro_addr, slash_ro_len) = env.registry.lookup_string(b"/");
    let (bad_req_addr, bad_req_len) = env.registry.lookup_string(HTTP_STATIC_BAD_REQUEST_MSG);
    let (too_large_addr, too_large_len) = env.registry.lookup_string(HTTP_STATIC_BODY_TOO_LARGE_MSG);
    let (internal_addr, internal_len) = env.registry.lookup_string(HTTP_STATIC_INTERNAL_ERROR_MSG);

    let entry_borrowed_params: Vec<bool> = env
      .user_fns
      .values()
      .find(|info| info.func_idx == entry_func_idx)
      .map(|info| info.borrowed_heap_params.clone())
      .unwrap_or_default();

    let hdr_layout = self.http_header_layout.as_ref().expect("HttpHeader");
    let req_layout = self.http_request_layout.as_ref().expect("HttpRequest");
    let resp_layout = self.http_response_layout.as_ref().expect("HttpResponse");
    let method_layout = self.http_method_layout.as_ref().expect("HttpMethod");
    let body_layout = self.http_body_layout.as_ref().expect("HttpBody");
    let res_layout = self.res_http_response_layout.as_ref().expect("Result<HttpResponse, String>");

    let hdr_name_off = struct_field_byte_offset(hdr_layout, "name");
    let hdr_val_off = struct_field_byte_offset(hdr_layout, "value");
    let hdr_hdr_word = hdr_layout.kind_and_size;

    let req_method_off = struct_field_byte_offset(req_layout, "method");
    let req_path_off = struct_field_byte_offset(req_layout, "path");
    let req_headers_off = struct_field_byte_offset(req_layout, "headers");
    let req_body_off = struct_field_byte_offset(req_layout, "body");
    let req_hdr_word = req_layout.kind_and_size;

    let resp_status_off = struct_field_byte_offset(resp_layout, "status");
    let resp_headers_off = struct_field_byte_offset(resp_layout, "headers");
    let resp_body_off = struct_field_byte_offset(resp_layout, "body");

    let method_idx_of = |name: &str| -> i32 {
      method_layout
        .resolve_variant_index(&EdnTag::new(name), None)
        .expect("method variant") as i32
    };
    let wasi_method_to_perceus = [
      method_idx_of("get"),     // 0
      method_idx_of("head"),    // 1
      method_idx_of("post"),    // 2
      method_idx_of("put"),     // 3
      method_idx_of("delete"),  // 4
      method_idx_of("connect"), // 5
      method_idx_of("options"), // 6
      method_idx_of("trace"),   // 7
      method_idx_of("patch"),   // 8
    ];
    let method_other_idx = method_idx_of("other");
    let method_other_off = 16u64;
    let method_hdr_word = method_layout.kind_and_size;

    let body_empty_idx = body_layout.resolve_variant_index(&EdnTag::new("empty"), None).expect("empty") as i32;
    let body_text_idx = body_layout.resolve_variant_index(&EdnTag::new("text"), None).expect("text") as i32;
    let body_bytes_idx = body_layout.resolve_variant_index(&EdnTag::new("bytes"), None).expect("bytes") as i32;
    let body_text_off = 16u64;
    let body_bytes_off = 16u64;
    let body_hdr_word = body_layout.kind_and_size;

    let _res_ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let res_err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let res_ok_off = 16u64;
    let res_err_off = 16u64;

    // params: 0 = req_handle, 1 = resp_outparam
    let mut b = RawFnBuilder::new(2);
    let retptr = b.i32();
    let wasi_disc = b.i32();
    let is_head_req = b.i32();
    let suppress_body = b.i32();
    let m_ptr = b.i32();
    let m_len = b.i32();
    let m_str = b.i32();
    let method_enum = b.i32();
    let path_str = b.i32();
    let hdrs_handle = b.i32();
    let entries_ptr = b.i32();
    let entries_len = b.i32();
    let hdrs_list = b.i32();
    let idx = b.i32();
    let entry = b.i32();
    let n_ptr = b.i32();
    let n_len = b.i32();
    let v_ptr = b.i32();
    let v_len = b.i32();
    let hdr_bad = b.i32();
    let hdr_obj = b.i32();
    let n_str = b.i32();
    let v_str = b.i32();
    let in_body = b.i32();
    let in_stream = b.i32();
    let body_buf = b.i32();
    let body_cap = b.i32();
    let body_len = b.i32();
    let new_cap = b.i32();
    let chunk_ptr = b.i32();
    let chunk_len = b.i32();
    let read_err = b.i32();
    let body_too_large = b.i32();
    let body_enum = b.i32();
    let body_payload = b.i32();
    let req_obj = b.i32();
    let res_obj = b.i32();
    let resp_obj = b.i32();
    let status_f64 = b.f64();
    let status_i32 = b.i32();
    let out_fields = b.i32();
    let out_hdrs_list = b.i32();
    let out_hdrs_count = b.i32();
    let out_body_enum = b.i32();
    let out_body_ptr = b.i32();
    let out_body_len = b.i32();
    let expected_cl = b.i64();
    let parsed_cl = b.i64();
    let is_cl_name = b.i32();
    let out_resp = b.i32();
    let out_body = b.i32();
    let out_stream = b.i32();
    let write_err = b.i32();

    // Allocate 64-byte `retptr`.
    if let Some(init_idx) = env.init_globals_func_idx {
      b.emit(Instruction::Call(init_idx));
    }
    b.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(retptr),
    ]);

    // 1. Lift HTTP method.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalGet(retptr),
      Instruction::Call(req_method),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalTee(wasi_disc),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::LocalSet(is_head_req),
      Instruction::I32Const(method_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(method_enum),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(method_enum),
      Instruction::I32Const(method_hdr_word),
      Instruction::I32Store(mem_i32(4)),
    ]);

    b.extend([
      Instruction::LocalGet(wasi_disc),
      Instruction::I32Const(9),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(m_ptr),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(m_len),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::LocalGet(m_len),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_FREE),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(m_str),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(method_enum),
      Instruction::I32Const(method_other_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(method_enum),
      Instruction::LocalGet(m_str),
      Instruction::I32Store(mem_i32(method_other_off)),
      Instruction::Else,
    ]);
    for (wd, &pd) in wasi_method_to_perceus.iter().enumerate() {
      b.extend([
        Instruction::LocalGet(wasi_disc),
        Instruction::I32Const(wd as i32),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(method_enum),
        Instruction::I32Const(pd),
        Instruction::I32Store(mem_i32(8)),
        Instruction::End,
      ]);
    }
    b.emit(Instruction::End);

    // 2. Lift path-with-query.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalGet(retptr),
      Instruction::Call(req_path),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(m_ptr),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(m_len),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(path_str),
      Instruction::LocalGet(m_ptr),
      Instruction::LocalGet(m_len),
      Instruction::Call(free_idx),
      Instruction::Else,
      Instruction::I32Const(slash_ro_addr),
      Instruction::I32Const(slash_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(path_str),
      Instruction::End,
    ]);

    // 3. Lift request headers -> List<HttpHeader>, freeing every CABI name/val + entries buffer and dropping `fields`.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::Call(req_headers),
      Instruction::LocalTee(hdrs_handle),
      Instruction::LocalGet(retptr),
      Instruction::Call(fields_entries),
      Instruction::LocalGet(hdrs_handle),
      Instruction::Call(fields_drop),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(entries_ptr),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(entries_len),
      Instruction::I32Const(16),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(hdrs_list),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Const((16 << 16) | DESC_LIST_HEAP),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(12)),
      Instruction::I32Const(0),
      Instruction::LocalSet(hdr_bad),
      Instruction::I32Const(0),
      Instruction::LocalSet(idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(idx),
      Instruction::LocalGet(entries_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries_ptr),
      Instruction::LocalGet(idx),
      Instruction::I32Const(16),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalSet(entry),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(n_ptr),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(n_len),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(v_ptr),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(12)),
      Instruction::LocalSet(v_len),
      Instruction::LocalGet(hdr_bad),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(n_ptr),
      Instruction::LocalGet(n_len),
      Instruction::Call(utf8_idx),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(utf8_idx),
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(n_ptr),
      Instruction::LocalGet(n_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(n_str),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(v_str),
      Instruction::I32Const(hdr_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(hdr_obj),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(hdr_obj),
      Instruction::I32Const(hdr_hdr_word),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(hdr_obj),
      Instruction::LocalGet(n_str),
      Instruction::I32Store(mem_i32(hdr_name_off)),
      Instruction::LocalGet(hdr_obj),
      Instruction::LocalGet(v_str),
      Instruction::I32Store(mem_i32(hdr_val_off)),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Const(DESC_LIST_HEAP),
      Instruction::Call(env.import_offset + FN_LIST_PREPARE_APPEND),
      Instruction::LocalTee(hdrs_list),
      Instruction::LocalGet(hdrs_list),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(hdr_obj),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::I32Const(1),
      Instruction::LocalSet(hdr_bad),
      Instruction::End,
      Instruction::End,
    ]);
    if !self.is_http_streaming {
      emit_check_is_content_length(&mut b, n_ptr, n_len, is_cl_name);
      b.extend([Instruction::LocalGet(is_cl_name), Instruction::If(BlockType::Empty)]);
      emit_parse_content_length(&mut b, v_ptr, v_len, parsed_cl);
      b.extend([
        Instruction::LocalGet(parsed_cl),
        Instruction::I64Const(i64::from(MAX_HTTP_BODY_BYTES)),
        Instruction::I64GtS,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(1),
        Instruction::LocalSet(body_too_large),
        Instruction::End,
        Instruction::End,
      ]);
    }
    b.extend([
      Instruction::LocalGet(n_ptr),
      Instruction::LocalGet(n_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entries_ptr),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(entries_len),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entries_ptr),
      Instruction::LocalGet(entries_len),
      Instruction::I32Const(16),
      Instruction::I32Mul,
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(hdr_bad),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(hdrs_list),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(path_str),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(body_too_large),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(hdrs_list),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(path_str),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(413),
      Instruction::I32Const(too_large_addr),
      Instruction::I32Const(too_large_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
    ]);

    // 4. Consume incoming-request body stream (up to 4 MiB) and drop `incoming-request`, `input-stream`, `incoming-body`.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalGet(retptr),
      Instruction::Call(req_consume),
      Instruction::LocalGet(0),
      Instruction::Call(req_drop),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(hdrs_list),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(path_str),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalTee(in_body),
      Instruction::LocalGet(retptr),
      Instruction::Call(in_body_stream),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(in_body),
      Instruction::Call(in_body_drop),
      Instruction::LocalGet(hdrs_list),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(path_str),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(method_enum),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::I32Const(400),
      Instruction::I32Const(bad_req_addr),
      Instruction::I32Const(bad_req_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(in_stream),
    ]);

    if let Some(sg) = self.http_stream_globals {
      let rbs_layout = self.readable_byte_stream_layout.as_ref().expect("ReadableByteStream layout");
      let stream_obj = b.i32();
      b.extend([
        // Build `HttpBody :empty` (`rc = 1`) without buffering the incoming body stream.
        Instruction::I32Const(body_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(body_enum),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_hdr_word),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_empty_idx),
        Instruction::I32Store(mem_i32(8)),
        // Allocate `ReadableByteStream` (`rc = 1`) and bind active request stream globals.
        Instruction::I32Const(rbs_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(stream_obj),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(stream_obj),
        Instruction::I32Const(rbs_layout.kind_and_size),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(stream_obj),
        Instruction::GlobalSet(sg.stream_obj),
        Instruction::LocalGet(in_stream),
        Instruction::GlobalSet(sg.in_stream),
        Instruction::LocalGet(in_body),
        Instruction::GlobalSet(sg.in_body),
        Instruction::I32Const(1),
        Instruction::GlobalSet(sg.active),
        // Construct Perceus `HttpRequest` (`rc = 1`) and invoke 2-arg streaming `entry_func_idx(req_obj, stream_obj)`.
        Instruction::I32Const(req_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(req_obj),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(req_obj),
        Instruction::I32Const(req_hdr_word),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(method_enum),
        Instruction::I32Store(mem_i32(req_method_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(path_str),
        Instruction::I32Store(mem_i32(req_path_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(hdrs_list),
        Instruction::I32Store(mem_i32(req_headers_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(body_enum),
        Instruction::I32Store(mem_i32(req_body_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(stream_obj),
        Instruction::Call(entry_func_idx),
        Instruction::LocalSet(res_obj),
      ]);
      if entry_borrowed_params.first().copied().unwrap_or(false) {
        b.extend([Instruction::LocalGet(req_obj), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
      if entry_borrowed_params.get(1).copied().unwrap_or(false) {
        b.extend([Instruction::LocalGet(stream_obj), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
      b.extend([
        // Clear active token and ensure child `input-stream` drops before parent `incoming-body` if unconsumed.
        Instruction::I32Const(0),
        Instruction::GlobalSet(sg.stream_obj),
        Instruction::GlobalGet(sg.active),
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(0),
        Instruction::GlobalSet(sg.active),
        Instruction::GlobalGet(sg.in_stream),
        Instruction::Call(in_stream_drop),
        Instruction::GlobalGet(sg.in_body),
        Instruction::Call(in_body_drop),
        Instruction::End,
      ]);
    } else {
      b.extend([
        Instruction::I32Const(0),
        Instruction::LocalSet(body_buf),
        Instruction::I32Const(0),
        Instruction::LocalSet(body_cap),
        Instruction::I32Const(0),
        Instruction::LocalSet(body_len),
        Instruction::I32Const(0),
        Instruction::LocalSet(read_err),
        Instruction::I32Const(0),
        Instruction::LocalSet(body_too_large),
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(in_stream),
        Instruction::I64Const(HTTP_READ_CHUNK_BYTES),
        Instruction::LocalGet(retptr),
        Instruction::Call(in_stream_read),
        Instruction::LocalGet(retptr),
        Instruction::I32Load8U(mem_u8(0)),
        Instruction::If(BlockType::Empty),
        // Stream error variant: 0 = last-operation-failed(error), 1 = closed (EOF).
        Instruction::LocalGet(retptr),
        Instruction::I32Load8U(mem_u8(4)),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(8)),
        Instruction::Call(error_drop),
        Instruction::I32Const(1),
        Instruction::LocalSet(read_err),
        Instruction::End,
        Instruction::Br(2),
        Instruction::End,
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(chunk_ptr),
        Instruction::LocalGet(retptr),
        Instruction::I32Load(mem_i32(8)),
        Instruction::LocalTee(chunk_len),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(chunk_ptr),
        Instruction::LocalGet(chunk_len),
        Instruction::Call(free_idx),
        Instruction::Br(2),
        Instruction::End,
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::I32Const(MAX_HTTP_BODY_BYTES),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(chunk_ptr),
        Instruction::LocalGet(chunk_len),
        Instruction::Call(free_idx),
        Instruction::I32Const(1),
        Instruction::LocalSet(body_too_large),
        Instruction::Br(2),
        Instruction::End,
        // Grow `body_buf` (a Perceus String/Buffer cell with 12-byte header) if needed.
        // Capping growth at MAX_HTTP_BODY_BYTES and adopting `body_buf` directly as the
        // HttpBody payload avoids a second 4 MiB copy under Wasmtime's 8 MiB memory cap.
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::LocalGet(body_cap),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_cap),
        Instruction::I32Const(4096),
        Instruction::I32LtU,
        Instruction::If(BlockType::Result(ValType::I32)),
        Instruction::I32Const(4096),
        Instruction::Else,
        Instruction::LocalGet(body_cap),
        Instruction::I32Const(2),
        Instruction::I32Shl,
        Instruction::End,
        Instruction::LocalSet(new_cap),
        Instruction::LocalGet(new_cap),
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::I32LtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::LocalSet(new_cap),
        Instruction::End,
        Instruction::LocalGet(new_cap),
        Instruction::I32Const(MAX_HTTP_BODY_BYTES),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(MAX_HTTP_BODY_BYTES),
        Instruction::LocalSet(new_cap),
        Instruction::End,
        // alloc_bytes (reusing `body_enum`) = ((12 + new_cap) + 7) & !7
        Instruction::LocalGet(new_cap),
        Instruction::I32Const(19),
        Instruction::I32Add,
        Instruction::I32Const(-8),
        Instruction::I32And,
        Instruction::LocalTee(body_enum),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(body_payload),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(body_payload),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(FREE_LIST_MAX_BYTES),
        Instruction::I32LtU,
        Instruction::Select,
        Instruction::I32Const(16),
        Instruction::I32Shl,
        Instruction::I32Const(DESC_BUFFER),
        Instruction::I32Or,
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(body_buf),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_payload),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(body_buf),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(body_len),
        Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
        Instruction::LocalGet(body_buf),
        Instruction::Call(env.import_offset + FN_FREE),
        Instruction::End,
        Instruction::LocalGet(body_payload),
        Instruction::LocalSet(body_buf),
        Instruction::LocalGet(new_cap),
        Instruction::LocalSet(body_cap),
        Instruction::End,
        Instruction::LocalGet(body_buf),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(body_len),
        Instruction::I32Add,
        Instruction::LocalGet(chunk_ptr),
        Instruction::LocalGet(chunk_len),
        Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
        Instruction::LocalGet(body_len),
        Instruction::LocalGet(chunk_len),
        Instruction::I32Add,
        Instruction::LocalSet(body_len),
        Instruction::LocalGet(chunk_ptr),
        Instruction::LocalGet(chunk_len),
        Instruction::Call(free_idx),
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
        Instruction::LocalGet(in_stream),
        Instruction::Call(in_stream_drop),
        Instruction::LocalGet(in_body),
        Instruction::Call(in_body_drop),
      ]);

      // Handle body read error or >4 MiB limit cleanly with zero leaks.
      b.extend([
        Instruction::LocalGet(read_err),
        Instruction::LocalGet(body_too_large),
        Instruction::I32Or,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::Call(env.import_offset + FN_FREE),
        Instruction::End,
        Instruction::LocalGet(hdrs_list),
        Instruction::Call(env.import_offset + FN_RC_DROP),
        Instruction::LocalGet(path_str),
        Instruction::Call(env.import_offset + FN_RC_DROP),
        Instruction::LocalGet(method_enum),
        Instruction::Call(env.import_offset + FN_RC_DROP),
        Instruction::LocalGet(body_too_large),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(1),
        Instruction::I32Const(413),
        Instruction::I32Const(too_large_addr),
        Instruction::I32Const(too_large_len),
        Instruction::LocalGet(retptr),
        Instruction::Call(send_plain_idx),
        Instruction::Else,
        Instruction::LocalGet(1),
        Instruction::I32Const(400),
        Instruction::I32Const(bad_req_addr),
        Instruction::I32Const(bad_req_len),
        Instruction::LocalGet(retptr),
        Instruction::Call(send_plain_idx),
        Instruction::End,
        Instruction::LocalGet(retptr),
        Instruction::I32Const(HTTP_RETPTR_BYTES),
        Instruction::Call(free_idx),
        Instruction::Return,
        Instruction::End,
      ]);

      // Build HttpBody (:empty / :text String / :bytes Buffer) adopting `body_buf` zero-copy.
      b.extend([
        Instruction::I32Const(body_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(body_enum),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_hdr_word),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(body_len),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::Call(env.import_offset + FN_FREE),
        Instruction::End,
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_empty_idx),
        Instruction::I32Store(mem_i32(8)),
        Instruction::Else,
        Instruction::LocalGet(body_buf),
        Instruction::LocalGet(body_len),
        Instruction::I32Store(mem_i32(8)),
        Instruction::LocalGet(body_buf),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(body_len),
        Instruction::Call(utf8_idx),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(body_buf),
        Instruction::LocalGet(body_buf),
        Instruction::I32Load(mem_i32(4)),
        Instruction::I32Const(!0xFFFF),
        Instruction::I32And,
        Instruction::I32Const(DESC_STRING),
        Instruction::I32Or,
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_text_idx),
        Instruction::I32Store(mem_i32(8)),
        Instruction::LocalGet(body_enum),
        Instruction::LocalGet(body_buf),
        Instruction::I32Store(mem_i32(body_text_off)),
        Instruction::Else,
        Instruction::LocalGet(body_enum),
        Instruction::I32Const(body_bytes_idx),
        Instruction::I32Store(mem_i32(8)),
        Instruction::LocalGet(body_enum),
        Instruction::LocalGet(body_buf),
        Instruction::I32Store(mem_i32(body_bytes_off)),
        Instruction::End,
        Instruction::End,
      ]);

      // 5. Construct Perceus `HttpRequest` (`rc = 1`) and invoke `entry_func_idx` (consumes `req_obj`!).
      b.extend([
        Instruction::I32Const(req_layout.total_bytes),
        Instruction::Call(env.import_offset + FN_ALLOC),
        Instruction::LocalTee(req_obj),
        Instruction::I32Const(1),
        Instruction::I32Store(mem_i32(0)),
        Instruction::LocalGet(req_obj),
        Instruction::I32Const(req_hdr_word),
        Instruction::I32Store(mem_i32(4)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(method_enum),
        Instruction::I32Store(mem_i32(req_method_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(path_str),
        Instruction::I32Store(mem_i32(req_path_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(hdrs_list),
        Instruction::I32Store(mem_i32(req_headers_off)),
        Instruction::LocalGet(req_obj),
        Instruction::LocalGet(body_enum),
        Instruction::I32Store(mem_i32(req_body_off)),
        Instruction::LocalGet(req_obj),
        Instruction::Call(entry_func_idx),
        Instruction::LocalSet(res_obj),
      ]);
      if entry_borrowed_params.first().copied().unwrap_or(false) {
        b.extend([Instruction::LocalGet(req_obj), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
    }

    // 6. Inspect `Result<HttpResponse, String>`.
    b.extend([
      Instruction::LocalGet(res_obj),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Const(res_err_idx),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(res_obj),
      Instruction::I32Load(mem_i32(res_err_off)),
      Instruction::LocalSet(m_str),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::LocalGet(m_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(m_str),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
    ]);

    // `:ok(resp_obj)`: validate status in 200..=599 (finite integer).
    b.extend([
      Instruction::LocalGet(res_obj),
      Instruction::I32Load(mem_i32(res_ok_off)),
      Instruction::LocalTee(resp_obj),
      Instruction::F64Load(mem_f64(resp_status_off)),
      Instruction::LocalTee(status_f64),
      Instruction::LocalGet(status_f64),
      Instruction::F64Floor,
      Instruction::F64Ne,
      Instruction::LocalGet(status_f64),
      Instruction::F64Const(Ieee64::from(200.0)),
      Instruction::F64Lt,
      Instruction::I32Or,
      Instruction::LocalGet(status_f64),
      Instruction::F64Const(Ieee64::from(599.0)),
      Instruction::F64Gt,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::I32Const(internal_addr),
      Instruction::I32Const(internal_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(status_f64),
      Instruction::I32TruncF64U,
      Instruction::LocalSet(status_i32),
      Instruction::LocalGet(is_head_req),
      Instruction::LocalGet(status_i32),
      Instruction::I32Const(304),
      Instruction::I32Eq,
      Instruction::I32Or,
      Instruction::LocalSet(suppress_body),
    ]);

    // Extract zero-copy response body `(out_body_ptr, out_body_len)` from `HttpBody` (`DESC_STRING` or `DESC_BUFFER`).
    b.extend([
      Instruction::LocalGet(resp_obj),
      Instruction::I32Load(mem_i32(resp_body_off)),
      Instruction::LocalTee(out_body_enum),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(wasi_disc),
      Instruction::I32Const(body_empty_idx),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(out_body_ptr),
      Instruction::I32Const(0),
      Instruction::LocalSet(out_body_len),
      Instruction::Else,
      Instruction::LocalGet(wasi_disc),
      Instruction::I32Const(body_text_idx),
      Instruction::I32Eq,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::LocalGet(out_body_enum),
      Instruction::I32Load(mem_i32(body_text_off)),
      Instruction::Else,
      Instruction::LocalGet(out_body_enum),
      Instruction::I32Load(mem_i32(body_bytes_off)),
      Instruction::End,
      Instruction::LocalTee(body_payload),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalSet(out_body_ptr),
      Instruction::LocalGet(body_payload),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(out_body_len),
      Instruction::End,
    ]);

    // Build outgoing `fields` zero-copy from `(hdr_name + 12, name_len)` & `(hdr_val + 12, val_len)`,
    // validating any explicit `Content-Length` header against `out_body_len`.
    b.extend([
      Instruction::Call(fields_new),
      Instruction::LocalSet(out_fields),
      Instruction::LocalGet(resp_obj),
      Instruction::I32Load(mem_i32(resp_headers_off)),
      Instruction::LocalTee(out_hdrs_list),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(out_hdrs_count),
      Instruction::I64Const(-1),
      Instruction::LocalSet(expected_cl),
      Instruction::I32Const(0),
      Instruction::LocalSet(idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(idx),
      Instruction::LocalGet(out_hdrs_count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(out_hdrs_list),
      Instruction::LocalGet(idx),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(16)),
      Instruction::LocalSet(hdr_obj),
      Instruction::LocalGet(hdr_obj),
      Instruction::I32Load(mem_i32(hdr_name_off)),
      Instruction::LocalTee(n_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalSet(n_ptr),
      Instruction::LocalGet(n_str),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(n_len),
      Instruction::LocalGet(hdr_obj),
      Instruction::I32Load(mem_i32(hdr_val_off)),
      Instruction::LocalTee(v_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalSet(v_ptr),
      Instruction::LocalGet(v_str),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(v_len),
    ]);
    emit_check_is_content_length(&mut b, n_ptr, n_len, is_cl_name);
    b.extend([Instruction::LocalGet(is_cl_name), Instruction::If(BlockType::Empty)]);
    emit_parse_content_length(&mut b, v_ptr, v_len, parsed_cl);
    b.extend([
      Instruction::LocalGet(parsed_cl),
      Instruction::I64Const(0),
      Instruction::I64LtS,
      Instruction::LocalGet(expected_cl),
      Instruction::I64Const(0),
      Instruction::I64GeS,
      Instruction::LocalGet(expected_cl),
      Instruction::LocalGet(parsed_cl),
      Instruction::I64Ne,
      Instruction::I32And,
      Instruction::I32Or,
      // HEAD and 304 may describe the length of the selected representation.
      Instruction::LocalGet(suppress_body),
      Instruction::I32Eqz,
      Instruction::LocalGet(parsed_cl),
      Instruction::LocalGet(out_body_len),
      Instruction::I64ExtendI32U,
      Instruction::I64Ne,
      Instruction::I32And,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_fields),
      Instruction::Call(fields_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::I32Const(internal_addr),
      Instruction::I32Const(internal_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(parsed_cl),
      Instruction::LocalSet(expected_cl),
      Instruction::End,
      Instruction::LocalGet(out_fields),
      Instruction::LocalGet(n_ptr),
      Instruction::LocalGet(n_len),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(fields_append),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_fields),
      Instruction::Call(fields_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::I32Const(internal_addr),
      Instruction::I32Const(internal_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
    ]);

    let commit_response = |b: &mut RawFnBuilder| {
      b.extend([
        Instruction::LocalGet(1),
        Instruction::I32Const(0),
        Instruction::LocalGet(out_resp),
        Instruction::I32Const(0),
        Instruction::I64Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::Call(outparam_set),
      ]);
    };

    // Construct `outgoing-response`, set status, acquire `outgoing-body` + `output-stream`,
    // commit `response-outparam.set`, stream zero-copy body bytes, drop handles, and `$rc_drop(res_obj)`!
    b.extend([
      Instruction::LocalGet(out_fields),
      Instruction::Call(resp_new),
      Instruction::LocalTee(out_resp),
      Instruction::LocalGet(status_i32),
      Instruction::Call(resp_set_status),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_resp),
      Instruction::Call(resp_drop),
      Instruction::LocalGet(1),
      Instruction::I32Const(500),
      Instruction::I32Const(internal_addr),
      Instruction::I32Const(internal_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(send_plain_idx),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(suppress_body),
      Instruction::If(BlockType::Empty),
    ]);
    commit_response(&mut b);
    b.extend([
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(out_resp),
      Instruction::LocalGet(retptr),
      Instruction::Call(resp_body),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_resp),
      Instruction::Call(resp_drop),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalTee(out_body),
      Instruction::LocalGet(retptr),
      Instruction::Call(out_body_write),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_body),
      Instruction::Call(out_body_drop),
      Instruction::LocalGet(out_resp),
      Instruction::Call(resp_drop),
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(out_stream),
    ]);
    commit_response(&mut b);
    b.extend([
      Instruction::I32Const(0),
      Instruction::LocalSet(write_err),
      Instruction::LocalGet(out_body_len),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_stream),
      Instruction::LocalGet(out_body_ptr),
      Instruction::LocalGet(out_body_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(write_all_idx),
      Instruction::LocalSet(write_err),
      Instruction::End,
      Instruction::LocalGet(out_stream),
      Instruction::Call(out_stream_drop),
      Instruction::LocalGet(write_err),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_body),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::LocalGet(retptr),
      Instruction::Call(out_body_finish),
    ]);
    self.emit_http_finish_cleanup(&mut b, retptr);
    b.extend([
      Instruction::Else,
      Instruction::LocalGet(out_body),
      Instruction::Call(out_body_drop),
      Instruction::End,
      // Release Perceus Result<HttpResponse, String> and 64-byte retptr!
      Instruction::LocalGet(res_obj),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(HTTP_RETPTR_BYTES),
      Instruction::Call(free_idx),
    ]);
    b.finish()
  }
}

fn emit_check_is_content_length(b: &mut RawFnBuilder, ptr_local: u32, len_local: u32, out_bool: u32) {
  const TARGET: &[u8; 14] = b"content-length";
  b.extend([
    Instruction::I32Const(0),
    Instruction::LocalSet(out_bool),
    Instruction::LocalGet(len_local),
    Instruction::I32Const(TARGET.len() as i32),
    Instruction::I32Eq,
    Instruction::If(BlockType::Empty),
  ]);
  for (i, &ch) in TARGET.iter().enumerate() {
    b.emit(Instruction::LocalGet(ptr_local));
    b.emit(Instruction::I32Load8U(mem_u8(i as u64)));
    if ch == b'-' {
      b.emit(Instruction::I32Const(i32::from(ch)));
    } else {
      b.emit(Instruction::I32Const(0x20));
      b.emit(Instruction::I32Or);
      b.emit(Instruction::I32Const(i32::from(ch)));
    }
    b.emit(Instruction::I32Eq);
    if i > 0 {
      b.emit(Instruction::I32And);
    }
  }
  b.extend([Instruction::LocalSet(out_bool), Instruction::End]);
}

fn emit_parse_content_length(b: &mut RawFnBuilder, ptr_local: u32, len_local: u32, out_i64: u32) {
  let start = b.i32();
  let end = b.i32();
  let idx = b.i32();
  let ch = b.i32();
  let invalid = b.i32();
  let acc = b.i64();

  b.extend([
    Instruction::I64Const(-1),
    Instruction::LocalSet(out_i64),
    Instruction::I32Const(0),
    Instruction::LocalSet(start),
    Instruction::LocalGet(len_local),
    Instruction::LocalSet(end),
    // Trim leading space / tab.
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(start),
    Instruction::LocalGet(end),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(ptr_local),
    Instruction::LocalGet(start),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalTee(ch),
    Instruction::I32Const(b' ' as i32),
    Instruction::I32Ne,
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'\t' as i32),
    Instruction::I32Ne,
    Instruction::I32And,
    Instruction::BrIf(1),
    Instruction::LocalGet(start),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(start),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    // Trim trailing space / tab.
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(end),
    Instruction::LocalGet(start),
    Instruction::I32LeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(ptr_local),
    Instruction::LocalGet(end),
    Instruction::I32Add,
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalTee(ch),
    Instruction::I32Const(b' ' as i32),
    Instruction::I32Ne,
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'\t' as i32),
    Instruction::I32Ne,
    Instruction::I32And,
    Instruction::BrIf(1),
    Instruction::LocalGet(end),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::LocalSet(end),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(start),
    Instruction::LocalGet(end),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::Else,
    Instruction::I64Const(0),
    Instruction::LocalSet(acc),
    Instruction::I32Const(0),
    Instruction::LocalSet(invalid),
    Instruction::LocalGet(start),
    Instruction::LocalSet(idx),
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(idx),
    Instruction::LocalGet(end),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(ptr_local),
    Instruction::LocalGet(idx),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalTee(ch),
    Instruction::I32Const(b'0' as i32),
    Instruction::I32LtU,
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'9' as i32),
    Instruction::I32GtU,
    Instruction::I32Or,
    Instruction::LocalGet(acc),
    Instruction::I64Const(i64::MAX),
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'0' as i32),
    Instruction::I32Sub,
    Instruction::I64ExtendI32U,
    Instruction::I64Sub,
    Instruction::I64Const(10),
    Instruction::I64DivU,
    Instruction::I64GtU,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(1),
    Instruction::LocalSet(invalid),
    Instruction::Br(2),
    Instruction::End,
    Instruction::LocalGet(acc),
    Instruction::I64Const(10),
    Instruction::I64Mul,
    Instruction::LocalGet(ch),
    Instruction::I32Const(b'0' as i32),
    Instruction::I32Sub,
    Instruction::I64ExtendI32U,
    Instruction::I64Add,
    Instruction::LocalSet(acc),
    Instruction::LocalGet(idx),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(idx),
    Instruction::Br(0),
    Instruction::End,
    Instruction::End,
    Instruction::LocalGet(invalid),
    Instruction::I32Eqz,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(acc),
    Instruction::LocalSet(out_i64),
    Instruction::End,
    Instruction::End,
  ]);
}

// ---------------------------------------------------------------------------
// Canonical ABI Export & Import Adapters (`defwasm-export` / `defwasm-import`)
// ---------------------------------------------------------------------------

fn emit_flat_convert(b: &mut RawFnBuilder, from: ValType, to: ValType) {
  match (from, to) {
    (a, c) if a == c => {}
    (ValType::I32, ValType::I64) => b.emit(Instruction::I64ExtendI32U),
    (ValType::I32, ValType::F32) => b.emit(Instruction::F32ReinterpretI32),
    (ValType::F32, ValType::I32) => b.emit(Instruction::I32ReinterpretF32),
    (ValType::F32, ValType::I64) => {
      b.extend([Instruction::I32ReinterpretF32, Instruction::I64ExtendI32U]);
    }
    (ValType::F64, ValType::I64) => b.emit(Instruction::I64ReinterpretF64),
    (ValType::I64, ValType::I32) => b.emit(Instruction::I32WrapI64),
    (ValType::I64, ValType::F32) => {
      b.extend([Instruction::I32WrapI64, Instruction::F32ReinterpretI32]);
    }
    (ValType::I64, ValType::F64) => b.emit(Instruction::F64ReinterpretI64),
    _ => b.emit(Instruction::Unreachable),
  }
}

fn emit_flat_zero(b: &mut RawFnBuilder, vt: ValType) {
  b.emit(match vt {
    ValType::I32 => Instruction::I32Const(0),
    ValType::I64 => Instruction::I64Const(0),
    ValType::F32 => Instruction::F32Const(Ieee32::from(0.0)),
    ValType::F64 => Instruction::F64Const(Ieee64::from(0.0)),
    _ => Instruction::Unreachable,
  });
}

impl ComponentModulePlan {
  fn build_cabi_post_return_fn(&self, adapter: &CabiExportAdapter) -> Function {
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let res_ty = &adapter.result.0;
    let flat_res = cabi_flat_types(res_ty);
    if flat_res.len() > CABI_MAX_FLAT_RESULTS {
      // Param 0 is `retptr` pointing to `cabi_memory_layout(res_ty)`.
      let mut b = RawFnBuilder::new(1);
      if let Some(&drop_idx) = self.cabi_drop_fns.get(res_ty) {
        b.extend([Instruction::LocalGet(0), Instruction::Call(drop_idx)]);
      }
      let layout = cabi_memory_layout(res_ty);
      if layout.size > 0 {
        b.extend([
          Instruction::LocalGet(0),
          Instruction::I32Const(layout.size),
          Instruction::Call(free_idx),
        ]);
      }
      b.finish()
    } else {
      // Single flat result owning memory (never occurs for String/Buffer/List since they have 2 flat i32s,
      // kept here for completeness).
      RawFnBuilder::new(flat_res.len() as u32).finish()
    }
  }

  /// Store flat locals `flat_locals[0..]` (with types `src_types`) into memory `dst_addr + dst_off`
  /// according to `ty`'s Canonical ABI layout.
  fn emit_store_flat_to_mem(
    &self,
    b: &mut RawFnBuilder,
    ty: &CabiType,
    flat_locals: &[u32],
    src_types: &[ValType],
    dst_addr: u32,
    dst_off: i32,
  ) {
    let actual_types = cabi_flat_types(ty);
    match ty {
      CabiType::Unit => {}
      CabiType::Bool => {
        let v = b.i32();
        b.emit(Instruction::LocalGet(flat_locals[0]));
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.extend([
          Instruction::LocalTee(v),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(v),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
        ]);
      }
      CabiType::Char => {
        let cp = b.i32();
        b.emit(Instruction::LocalGet(flat_locals[0]));
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.extend([
          Instruction::LocalTee(cp),
          Instruction::I32Const(0x10_FFFF),
          Instruction::I32GtU,
          Instruction::LocalGet(cp),
          Instruction::I32Const(-0x800),
          Instruction::I32And,
          Instruction::I32Const(0xD800),
          Instruction::I32Eq,
          Instruction::I32Or,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(cp),
          Instruction::I32Store(mem_i32(dst_off as u64)),
        ]);
      }
      CabiType::Resource { .. } => {
        b.extend([Instruction::LocalGet(dst_addr), Instruction::LocalGet(flat_locals[0])]);
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.emit(Instruction::I32Store(mem_i32(dst_off as u64)));
      }
      CabiType::Number => {
        b.extend([Instruction::LocalGet(dst_addr), Instruction::LocalGet(flat_locals[0])]);
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.emit(Instruction::F64Store(mem_f64(dst_off as u64)));
      }
      CabiType::Numeric(kind) => {
        let tmp = b.local(actual_types[0]);
        b.emit(Instruction::LocalGet(flat_locals[0]));
        emit_flat_convert(b, src_types[0], actual_types[0]);
        b.emit(Instruction::LocalSet(tmp));
        match kind {
          CalcitNumericRefinement::Int8 | CalcitNumericRefinement::Int16 => {
            let (lo, hi) = if *kind == CalcitNumericRefinement::Int8 {
              (-128, 127)
            } else {
              (-32_768, 32_767)
            };
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I32Const(lo),
              Instruction::I32LtS,
              Instruction::LocalGet(tmp),
              Instruction::I32Const(hi),
              Instruction::I32GtS,
              Instruction::I32Or,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::UInt8 | CalcitNumericRefinement::UInt16 => {
            let hi = if *kind == CalcitNumericRefinement::UInt8 { 255 } else { 65_535 };
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I32Const(hi),
              Instruction::I32GtU,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::Int64 => {
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I64Const(-9_007_199_254_740_991),
              Instruction::I64LtS,
              Instruction::LocalGet(tmp),
              Instruction::I64Const(9_007_199_254_740_991),
              Instruction::I64GtS,
              Instruction::I32Or,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::UInt64 => {
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I64Const(9_007_199_254_740_991),
              Instruction::I64GtU,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::Float32 => {
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::LocalGet(tmp),
              Instruction::F32Ne,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::Char => {
            b.extend([
              Instruction::LocalGet(tmp),
              Instruction::I32Const(0x10_FFFF),
              Instruction::I32GtU,
              Instruction::LocalGet(tmp),
              Instruction::I32Const(-0x800),
              Instruction::I32And,
              Instruction::I32Const(0xD800),
              Instruction::I32Eq,
              Instruction::I32Or,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
            ]);
          }
          CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Float64 => {}
        }
        b.extend([Instruction::LocalGet(dst_addr), Instruction::LocalGet(tmp)]);
        b.emit(match kind {
          CalcitNumericRefinement::Int8 | CalcitNumericRefinement::UInt8 => Instruction::I32Store8(mem_u8(dst_off as u64)),
          CalcitNumericRefinement::Int16 | CalcitNumericRefinement::UInt16 => Instruction::I32Store16(mem_i16(dst_off as u64)),
          CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
            Instruction::I32Store(mem_i32(dst_off as u64))
          }
          CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => Instruction::I64Store(mem_i64(dst_off as u64)),
          CalcitNumericRefinement::Float32 => Instruction::F32Store(mem_f32(dst_off as u64)),
          CalcitNumericRefinement::Float64 => Instruction::F64Store(mem_f64(dst_off as u64)),
        });
      }
      CabiType::String | CabiType::Buffer | CabiType::List(_) => {
        for k in 0..2 {
          b.extend([Instruction::LocalGet(dst_addr), Instruction::LocalGet(flat_locals[k])]);
          emit_flat_convert(b, src_types[k], actual_types[k]);
          b.emit(Instruction::I32Store(mem_i32((dst_off + (k as i32) * 4) as u64)));
        }
      }
      CabiType::Tuple(items) => {
        let (_, offsets) = cabi_fields_layout(items.iter());
        let mut cursor = 0usize;
        for (it, off) in items.iter().zip(offsets) {
          let n = cabi_flat_types(it).len();
          self.emit_store_flat_to_mem(
            b,
            it,
            &flat_locals[cursor..cursor + n],
            &src_types[cursor..cursor + n],
            dst_addr,
            dst_off + off,
          );
          cursor += n;
        }
      }
      CabiType::Struct { wit_fields, .. } => {
        let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
        let mut cursor = 0usize;
        for ((_, ft), off) in wit_fields.iter().zip(offsets) {
          let n = cabi_flat_types(ft).len();
          self.emit_store_flat_to_mem(
            b,
            ft,
            &flat_locals[cursor..cursor + n],
            &src_types[cursor..cursor + n],
            dst_addr,
            dst_off + off,
          );
          cursor += n;
        }
      }
      CabiType::Option(inner) => {
        let cases = [vec![], vec![(**inner).clone()]];
        self.emit_store_flat_variant_to_mem(b, &cases, flat_locals, src_types, dst_addr, dst_off);
      }
      CabiType::Result(ok, err) => {
        let cases = [vec![(**ok).clone()], vec![(**err).clone()]];
        self.emit_store_flat_variant_to_mem(b, &cases, flat_locals, src_types, dst_addr, dst_off);
      }
      CabiType::Enum { wit_variants, .. } => {
        let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
        self.emit_store_flat_variant_to_mem(b, &cases, flat_locals, src_types, dst_addr, dst_off);
      }
    }
  }

  fn emit_store_flat_variant_to_mem(
    &self,
    b: &mut RawFnBuilder,
    cases: &[Vec<CabiType>],
    flat_locals: &[u32],
    src_types: &[ValType],
    dst_addr: u32,
    dst_off: i32,
  ) {
    let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(cases);
    let disc_sz = cabi_enum_discrim_size(cases.len());
    let disc = b.i32();
    b.emit(Instruction::LocalGet(flat_locals[0]));
    emit_flat_convert(b, src_types[0], ValType::I32);
    b.emit(Instruction::LocalTee(disc));
    b.extend([
      Instruction::I32Const(cases.len() as i32),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(dst_addr),
      Instruction::LocalGet(disc),
    ]);
    b.emit(match disc_sz {
      1 => Instruction::I32Store8(mem_u8(dst_off as u64)),
      2 => Instruction::I32Store16(mem_i16(dst_off as u64)),
      _ => Instruction::I32Store(mem_i32(dst_off as u64)),
    });
    for (c_idx, (case_fields, (_, offsets))) in cases.iter().zip(payloads_layout).enumerate() {
      if !case_fields.is_empty() {
        b.extend([
          Instruction::LocalGet(disc),
          Instruction::I32Const(c_idx as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
        ]);
        let mut cursor = 1usize;
        for (ft, off) in case_fields.iter().zip(offsets) {
          let n = cabi_flat_types(ft).len();
          self.emit_store_flat_to_mem(
            b,
            ft,
            &flat_locals[cursor..cursor + n],
            &src_types[cursor..cursor + n],
            dst_addr,
            dst_off + payload_off + off,
          );
          cursor += n;
        }
        b.emit(Instruction::End);
      }
    }
  }

  /// Lift a Canonical ABI value from memory `src_addr + src_off` into a Perceus WASM local,
  /// freeing transferred CABI-owned buffers (`free_cabi == true`) via `$cabi_free`.
  #[allow(clippy::too_many_arguments)]
  fn emit_lift_cabi_from_mem(
    &self,
    owner: &str,
    b: &mut RawFnBuilder,
    env: &CompileEnv<'_>,
    cabi_ty: &CabiType,
    perceus_ty: &CalcitTypeAnnotation,
    src_addr: u32,
    src_off: i32,
    free_cabi: bool,
  ) -> Result<u32, PerceusCodegenError> {
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");
    let buf_copy_idx = self.fn_buf_from_cabi.expect("buf_from_cabi");

    let target_vt = wasm_val_type(perceus_ty);
    let out = b.local(target_vt);

    match cabi_ty {
      CabiType::Unit => {
        b.extend([Instruction::I32Const(0), Instruction::LocalSet(out)]);
      }
      CabiType::Bool => {
        let raw = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load8U(mem_u8(src_off as u64)),
          Instruction::LocalTee(raw),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(raw),
          Instruction::LocalSet(out),
        ]);
      }
      CabiType::Char => {
        let cp = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32(src_off as u64)),
          Instruction::LocalTee(cp),
          Instruction::I32Const(0x10_FFFF),
          Instruction::I32GtU,
          Instruction::LocalGet(cp),
          Instruction::I32Const(-0x800),
          Instruction::I32And,
          Instruction::I32Const(0xD800),
          Instruction::I32Eq,
          Instruction::I32Or,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
        ]);
        if target_vt == ValType::F64 {
          b.extend([Instruction::LocalGet(cp), Instruction::F64ConvertI32U, Instruction::LocalSet(out)]);
        } else {
          b.extend([Instruction::LocalGet(cp), Instruction::LocalSet(out)]);
        }
      }
      CabiType::Number => {
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::F64Load(mem_f64(src_off as u64)),
          Instruction::LocalSet(out),
        ]);
      }
      CabiType::Resource { desc_id, owned, .. } => {
        let layout = env
          .registry
          .lookup_struct_spec(None, perceus_ty, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, format!("missing StructLayout for WIT resource desc_id={desc_id}")))?;
        let handle = b.i32();
        let cell = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32(src_off as u64)),
          Instruction::LocalSet(handle),
          Instruction::I32Const(layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalSet(cell),
          Instruction::LocalGet(cell),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(cell),
          Instruction::I32Const(layout.kind_and_size),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(cell),
          Instruction::LocalGet(handle),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(cell),
          Instruction::I32Const(if *owned { 1 } else { 2 }),
          Instruction::I32Store(mem_i32(12)),
          Instruction::LocalGet(cell),
          Instruction::LocalSet(out),
        ]);
      }
      CabiType::Numeric(kind) => {
        b.emit(Instruction::LocalGet(src_addr));
        match kind {
          CalcitNumericRefinement::Int8 => {
            b.extend([Instruction::I32Load8S(mem_u8(src_off as u64)), Instruction::F64ConvertI32S]);
          }
          CalcitNumericRefinement::UInt8 => {
            b.extend([Instruction::I32Load8U(mem_u8(src_off as u64)), Instruction::F64ConvertI32U]);
          }
          CalcitNumericRefinement::Int16 => {
            b.extend([Instruction::I32Load16S(mem_i16(src_off as u64)), Instruction::F64ConvertI32S]);
          }
          CalcitNumericRefinement::UInt16 => {
            b.extend([Instruction::I32Load16U(mem_i16(src_off as u64)), Instruction::F64ConvertI32U]);
          }
          CalcitNumericRefinement::Int32 => {
            b.extend([Instruction::I32Load(mem_i32(src_off as u64)), Instruction::F64ConvertI32S]);
          }
          CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
            b.extend([Instruction::I32Load(mem_i32(src_off as u64)), Instruction::F64ConvertI32U]);
          }
          CalcitNumericRefinement::Int64 => {
            let v64 = b.i64();
            b.extend([
              Instruction::I64Load(mem_i64(src_off as u64)),
              Instruction::LocalTee(v64),
              Instruction::I64Const(-9_007_199_254_740_991),
              Instruction::I64LtS,
              Instruction::LocalGet(v64),
              Instruction::I64Const(9_007_199_254_740_991),
              Instruction::I64GtS,
              Instruction::I32Or,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
              Instruction::LocalGet(v64),
              Instruction::F64ConvertI64S,
            ]);
          }
          CalcitNumericRefinement::UInt64 => {
            let v64 = b.i64();
            b.extend([
              Instruction::I64Load(mem_i64(src_off as u64)),
              Instruction::LocalTee(v64),
              Instruction::I64Const(9_007_199_254_740_991),
              Instruction::I64GtU,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
              Instruction::LocalGet(v64),
              Instruction::F64ConvertI64U,
            ]);
          }
          CalcitNumericRefinement::Float32 => {
            let v32 = b.local(ValType::F32);
            b.extend([
              Instruction::F32Load(mem_f32(src_off as u64)),
              Instruction::LocalTee(v32),
              Instruction::LocalGet(v32),
              Instruction::F32Ne,
              Instruction::If(BlockType::Empty),
              Instruction::Unreachable,
              Instruction::End,
              Instruction::LocalGet(v32),
              Instruction::F64PromoteF32,
            ]);
          }
          CalcitNumericRefinement::Float64 => {
            b.emit(Instruction::F64Load(mem_f64(src_off as u64)));
          }
        }
        b.emit(Instruction::LocalSet(out));
      }
      CabiType::String | CabiType::Buffer => {
        let is_str = matches!(cabi_ty, CabiType::String);
        let ptr = b.i32();
        let len = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32(src_off as u64)),
          Instruction::LocalSet(ptr),
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32((src_off + 4) as u64)),
          Instruction::LocalSet(len),
          Instruction::LocalGet(ptr),
          Instruction::I64ExtendI32U,
          Instruction::LocalGet(len),
          Instruction::I64ExtendI32U,
          Instruction::I64Add,
          Instruction::MemorySize(0),
          Instruction::I64ExtendI32U,
          Instruction::I64Const(16),
          Instruction::I64Shl,
          Instruction::I64GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
        ]);
        if is_str {
          b.extend([
            Instruction::LocalGet(ptr),
            Instruction::LocalGet(len),
            Instruction::Call(utf8_idx),
            Instruction::I32Eqz,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
          ]);
        }
        b.extend([
          Instruction::LocalGet(ptr),
          Instruction::LocalGet(len),
          Instruction::Call(if is_str { str_copy_idx } else { buf_copy_idx }),
          Instruction::LocalSet(out),
        ]);
        if free_cabi {
          b.extend([
            Instruction::LocalGet(ptr),
            Instruction::I32Const(0),
            Instruction::I32Ne,
            Instruction::LocalGet(len),
            Instruction::I32Const(0),
            Instruction::I32GtU,
            Instruction::I32And,
            Instruction::If(BlockType::Empty),
            Instruction::LocalGet(ptr),
            Instruction::LocalGet(len),
            Instruction::Call(free_idx),
            Instruction::End,
          ]);
        }
      }
      CabiType::List(elem_cabi) => {
        let elem_ty = extract_list_elem_type(perceus_ty)
          .ok_or_else(|| PerceusCodegenError::new(owner, "expected List<T> in Canonical ABI lift"))?;
        let elem_clean = unwrap_schema_alias(elem_ty.as_ref()).unwrap_or(elem_ty);
        let elem_vt = wasm_val_type(elem_clean.as_ref());
        let elem_is_heap = classify_ownership(elem_clean.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
        let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let stride = 8i32;
        let elem_cabi_layout = cabi_memory_layout(elem_cabi);

        let ptr = b.i32();
        let len = b.i32();
        let cabi_bytes = b.i64();
        let alloc_bytes = b.i64();
        let total = b.i32();
        let size_tag = b.i32();
        let idx = b.i32();
        let elem_addr = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32(src_off as u64)),
          Instruction::LocalSet(ptr),
          Instruction::LocalGet(src_addr),
          Instruction::I32Load(mem_i32((src_off + 4) as u64)),
          Instruction::LocalSet(len),
        ]);
        if elem_cabi_layout.alignment > 1 {
          b.extend([
            Instruction::LocalGet(ptr),
            Instruction::I32Const(elem_cabi_layout.alignment - 1),
            Instruction::I32And,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
          ]);
        }
        b.extend([
          Instruction::LocalGet(len),
          Instruction::I64ExtendI32U,
          Instruction::I64Const(i64::from(elem_cabi_layout.size)),
          Instruction::I64Mul,
          Instruction::LocalTee(cabi_bytes),
          Instruction::I64Const(i64::from(u32::MAX)),
          Instruction::I64GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(ptr),
          Instruction::I64ExtendI32U,
          Instruction::LocalGet(cabi_bytes),
          Instruction::I64Add,
          Instruction::MemorySize(0),
          Instruction::I64ExtendI32U,
          Instruction::I64Const(16),
          Instruction::I64Shl,
          Instruction::I64GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(len),
          Instruction::I64ExtendI32U,
          Instruction::I64Const(i64::from(stride)),
          Instruction::I64Mul,
          Instruction::I64Const(16 + 7),
          Instruction::I64Add,
          Instruction::I64Const(!7i64),
          Instruction::I64And,
          Instruction::LocalTee(alloc_bytes),
          Instruction::I64Const(i64::from(i32::MAX as u32)),
          Instruction::I64GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(alloc_bytes),
          Instruction::I32WrapI64,
          Instruction::LocalTee(total),
          Instruction::I32Const(FREE_LIST_MAX_BYTES),
          Instruction::I32LtU,
          Instruction::If(BlockType::Result(ValType::I32)),
          Instruction::LocalGet(total),
          Instruction::Else,
          Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
          Instruction::End,
          Instruction::LocalSet(size_tag),
          Instruction::LocalGet(total),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(size_tag),
          Instruction::I32Const(16),
          Instruction::I32Shl,
          Instruction::I32Const(desc_id),
          Instruction::I32Or,
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(len),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(len),
          Instruction::I32Store(mem_i32(12)),
          Instruction::I32Const(0),
          Instruction::LocalSet(idx),
          Instruction::Block(BlockType::Empty),
          Instruction::Loop(BlockType::Empty),
          Instruction::LocalGet(idx),
          Instruction::LocalGet(len),
          Instruction::I32GeU,
          Instruction::BrIf(1),
          Instruction::LocalGet(ptr),
          Instruction::LocalGet(idx),
          Instruction::I32Const(elem_cabi_layout.size),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::LocalSet(elem_addr),
        ]);
        let lifted_elem = self.emit_lift_cabi_from_mem(owner, b, env, elem_cabi, elem_clean.as_ref(), elem_addr, 0, free_cabi)?;
        b.extend([
          Instruction::LocalGet(out),
          Instruction::LocalGet(idx),
          Instruction::I32Const(stride),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::LocalGet(lifted_elem),
        ]);
        b.emit(if elem_vt == ValType::F64 {
          Instruction::F64Store(mem_f64(16))
        } else {
          Instruction::I32Store(mem_i32(16))
        });
        b.extend([
          Instruction::LocalGet(idx),
          Instruction::I32Const(1),
          Instruction::I32Add,
          Instruction::LocalSet(idx),
          Instruction::Br(0),
          Instruction::End,
          Instruction::End,
        ]);
        if free_cabi && elem_cabi_layout.size > 0 {
          b.extend([
            Instruction::LocalGet(ptr),
            Instruction::I32Const(0),
            Instruction::I32Ne,
            Instruction::LocalGet(len),
            Instruction::I32Const(0),
            Instruction::I32GtU,
            Instruction::I32And,
            Instruction::If(BlockType::Empty),
            Instruction::LocalGet(ptr),
            Instruction::LocalGet(len),
            Instruction::I32Const(elem_cabi_layout.size),
            Instruction::I32Mul,
            Instruction::Call(free_idx),
            Instruction::End,
          ]);
        }
      }
      CabiType::Tuple(wit_items) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let CalcitTypeAnnotation::Tuple(slots) = p_target else {
          return Err(PerceusCodegenError::new(owner, "expected Tuple Perceus type in Canonical ABI lift"));
        };
        let (total_bytes, kind_and_size) = if let Some(s_layout) = env.registry.lookup_struct_spec(None, p_target, None) {
          (s_layout.total_bytes, s_layout.kind_and_size)
        } else {
          let any_heap = slots.iter().any(|s| classify_ownership(s.as_ref()).is_heap_managed());
          let desc = if any_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
          let tb = (16 + (slots.len() as i32) * 8).max(MIN_ALLOC_BYTES);
          let ks = (compute_header_size_tag(tb) << 16) | (desc & 0xFFFF);
          (tb, ks)
        };
        let (_, offsets) = cabi_fields_layout(wit_items.iter());
        let mut lifted_fields = Vec::with_capacity(wit_items.len());
        for (i, ((item_cabi, off), slot_ty)) in wit_items.iter().zip(offsets).zip(slots.iter()).enumerate() {
          let fvt = wasm_val_type(slot_ty.as_ref());
          let lv = self.emit_lift_cabi_from_mem(owner, b, env, item_cabi, slot_ty.as_ref(), src_addr, src_off + off, free_cabi)?;
          lifted_fields.push((16 + (i as u64) * 8, fvt, lv));
        }
        b.extend([
          Instruction::I32Const(total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(kind_and_size),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(wit_items.len() as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::I32Const(wit_items.len() as i32),
          Instruction::I32Store(mem_i32(12)),
        ]);
        for (foff, fvt, lv) in lifted_fields {
          b.extend([Instruction::LocalGet(out), Instruction::LocalGet(lv)]);
          b.emit(if fvt == ValType::F64 {
            Instruction::F64Store(mem_f64(foff))
          } else {
            Instruction::I32Store(mem_i32(foff))
          });
        }
      }
      CabiType::Struct { wit_fields, .. } => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let s_layout = env
          .registry
          .lookup_struct_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing StructLayout in Canonical ABI lift"))?;
        let (_, field_tys) = subst_struct_fields(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing StructTemplate in Canonical ABI lift"))?;
        let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
        let mut lifted_fields = Vec::with_capacity(wit_fields.len());
        for ((f_tag, f_cabi), off) in wit_fields.iter().zip(offsets) {
          let f_idx = s_layout
            .fields
            .iter()
            .position(|f| f.tag == *f_tag)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing struct field in Canonical ABI lift"))?;
          let sf = &s_layout.fields[f_idx];
          let (_, f_ty) = field_tys
            .iter()
            .find(|(t, _)| t == f_tag)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing struct field type in Canonical ABI lift"))?;
          let lv = self.emit_lift_cabi_from_mem(owner, b, env, f_cabi, f_ty.as_ref(), src_addr, src_off + off, free_cabi)?;
          lifted_fields.push((8 + (f_idx as u64) * 8, sf.val_type, lv));
        }
        b.extend([
          Instruction::I32Const(s_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(s_layout.kind_and_size),
          Instruction::I32Store(mem_i32(4)),
        ]);
        for (foff, fvt, lv) in lifted_fields {
          b.extend([Instruction::LocalGet(out), Instruction::LocalGet(lv)]);
          b.emit(if fvt == ValType::F64 {
            Instruction::F64Store(mem_f64(foff))
          } else {
            Instruction::I32Store(mem_i32(foff))
          });
        }
      }
      CabiType::Option(inner_cabi) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Option EnumLayout in Canonical ABI lift"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Option EnumTemplate in Canonical ABI lift"))?;
        let some_idx = e_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0);
        let none_idx = e_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1);
        let inner_ty = var_tys[some_idx].1[0].clone();
        let some_off = 16u64;
        let some_vt = wasm_val_type(inner_ty.as_ref());
        let cases = [vec![], vec![(**inner_cabi).clone()]];
        let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
        let hdr = e_layout.kind_and_size;
        let disc = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load8U(mem_u8(src_off as u64)),
          Instruction::LocalTee(disc),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(disc),
          Instruction::If(BlockType::Empty),
        ]);
        let lv = self.emit_lift_cabi_from_mem(
          owner,
          b,
          env,
          inner_cabi,
          inner_ty.as_ref(),
          src_addr,
          src_off + payload_off,
          free_cabi,
        )?;
        b.extend([
          Instruction::I32Const(e_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(hdr),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(some_idx as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(lv),
        ]);
        b.emit(if some_vt == ValType::F64 {
          Instruction::F64Store(mem_f64(some_off))
        } else {
          Instruction::I32Store(mem_i32(some_off))
        });
        b.extend([
          Instruction::Else,
          Instruction::I32Const(e_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(hdr),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(none_idx as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::End,
        ]);
      }
      CabiType::Result(ok_cabi, err_cabi) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Result EnumLayout in Canonical ABI lift"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Result EnumTemplate in Canonical ABI lift"))?;
        let ok_idx = e_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0);
        let err_idx = e_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1);
        let ok_ty = var_tys[ok_idx].1[0].clone();
        let err_ty = var_tys[err_idx].1[0].clone();
        let ok_off = 16u64;
        let err_off = 16u64;
        let ok_vt = wasm_val_type(ok_ty.as_ref());
        let err_vt = wasm_val_type(err_ty.as_ref());
        let cases = [vec![(**ok_cabi).clone()], vec![(**err_cabi).clone()]];
        let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
        let hdr = e_layout.kind_and_size;
        let disc = b.i32();
        b.extend([
          Instruction::LocalGet(src_addr),
          Instruction::I32Load8U(mem_u8(src_off as u64)),
          Instruction::LocalTee(disc),
          Instruction::I32Const(1),
          Instruction::I32GtU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(disc),
          Instruction::I32Eqz,
          Instruction::If(BlockType::Empty),
        ]);
        let ok_lv = self.emit_lift_cabi_from_mem(owner, b, env, ok_cabi, ok_ty.as_ref(), src_addr, src_off + payload_off, free_cabi)?;
        b.extend([
          Instruction::I32Const(e_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(hdr),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(ok_idx as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(ok_lv),
        ]);
        b.emit(if ok_vt == ValType::F64 {
          Instruction::F64Store(mem_f64(ok_off))
        } else {
          Instruction::I32Store(mem_i32(ok_off))
        });
        b.emit(Instruction::Else);
        let err_lv =
          self.emit_lift_cabi_from_mem(owner, b, env, err_cabi, err_ty.as_ref(), src_addr, src_off + payload_off, free_cabi)?;
        b.extend([
          Instruction::I32Const(e_layout.total_bytes),
          Instruction::Call(env.import_offset + FN_ALLOC),
          Instruction::LocalTee(out),
          Instruction::I32Const(1),
          Instruction::I32Store(mem_i32(0)),
          Instruction::LocalGet(out),
          Instruction::I32Const(hdr),
          Instruction::I32Store(mem_i32(4)),
          Instruction::LocalGet(out),
          Instruction::I32Const(err_idx as i32),
          Instruction::I32Store(mem_i32(8)),
          Instruction::LocalGet(out),
          Instruction::LocalGet(err_lv),
        ]);
        b.emit(if err_vt == ValType::F64 {
          Instruction::F64Store(mem_f64(err_off))
        } else {
          Instruction::I32Store(mem_i32(err_off))
        });
        b.emit(Instruction::End);
      }
      CabiType::Enum { wit_variants, .. } => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing EnumLayout in Canonical ABI lift"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing EnumTemplate in Canonical ABI lift"))?;
        let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
        let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(&cases);
        let disc_sz = cabi_enum_discrim_size(wit_variants.len());
        let hdr = e_layout.kind_and_size;
        let disc = b.i32();
        b.emit(Instruction::LocalGet(src_addr));
        b.emit(match disc_sz {
          1 => Instruction::I32Load8U(mem_u8(src_off as u64)),
          2 => Instruction::I32Load16U(mem_i16(src_off as u64)),
          _ => Instruction::I32Load(mem_i32(src_off as u64)),
        });
        b.extend([
          Instruction::LocalTee(disc),
          Instruction::I32Const(wit_variants.len() as i32),
          Instruction::I32GeU,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
        ]);
        for (wit_idx, ((v_tag, v_cabi_payloads), (_, p_offsets))) in wit_variants.iter().zip(payloads_layout).enumerate() {
          let p_idx = e_layout
            .resolve_variant_index(v_tag, None)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing enum variant in Canonical ABI lift"))?;
          let p_types = &var_tys[p_idx].1;
          b.extend([
            Instruction::LocalGet(disc),
            Instruction::I32Const(wit_idx as i32),
            Instruction::I32Eq,
            Instruction::If(BlockType::Empty),
          ]);
          let mut lifted_payloads = Vec::with_capacity(v_cabi_payloads.len());
          for (j, ((pc, off), pt)) in v_cabi_payloads.iter().zip(p_offsets).zip(p_types).enumerate() {
            let lv = self.emit_lift_cabi_from_mem(owner, b, env, pc, pt.as_ref(), src_addr, src_off + payload_off + off, free_cabi)?;
            lifted_payloads.push((16 + (j as u64) * 8, wasm_val_type(pt.as_ref()), lv));
          }
          b.extend([
            Instruction::I32Const(e_layout.total_bytes),
            Instruction::Call(env.import_offset + FN_ALLOC),
            Instruction::LocalTee(out),
            Instruction::I32Const(1),
            Instruction::I32Store(mem_i32(0)),
            Instruction::LocalGet(out),
            Instruction::I32Const(hdr),
            Instruction::I32Store(mem_i32(4)),
            Instruction::LocalGet(out),
            Instruction::I32Const(p_idx as i32),
            Instruction::I32Store(mem_i32(8)),
          ]);
          for (poff, pvt, lv) in lifted_payloads {
            b.extend([Instruction::LocalGet(out), Instruction::LocalGet(lv)]);
            b.emit(if pvt == ValType::F64 {
              Instruction::F64Store(mem_f64(poff))
            } else {
              Instruction::I32Store(mem_i32(poff))
            });
          }
          b.emit(Instruction::End);
        }
      }
    }
    Ok(out)
  }

  /// Lower a Perceus value `src_local` into memory `dst_addr + dst_off` using Canonical ABI layout,
  /// allocating owned CABI buffers via `cabi_realloc` (`own_cabi == true`).
  #[allow(clippy::too_many_arguments)]
  fn emit_lower_perceus_to_mem(
    &self,
    owner: &str,
    b: &mut RawFnBuilder,
    env: &CompileEnv<'_>,
    cabi_ty: &CabiType,
    perceus_ty: &CalcitTypeAnnotation,
    src_local: u32,
    dst_addr: u32,
    dst_off: i32,
    own_cabi: bool,
  ) -> Result<(), PerceusCodegenError> {
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    match cabi_ty {
      CabiType::Unit => {}
      CabiType::Bool => {
        b.extend([
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(src_local),
          Instruction::I32Const(0),
          Instruction::I32Ne,
          Instruction::I32Store8(mem_u8(dst_off as u64)),
        ]);
      }
      CabiType::Char => {
        let vt = wasm_val_type(perceus_ty);
        let cp = b.i32();
        if vt == ValType::F64 {
          b.extend([
            Instruction::LocalGet(src_local),
            Instruction::LocalGet(src_local),
            Instruction::F64Floor,
            Instruction::F64Ne,
            Instruction::LocalGet(src_local),
            Instruction::F64Const(Ieee64::from(0.0)),
            Instruction::F64Lt,
            Instruction::I32Or,
            Instruction::LocalGet(src_local),
            Instruction::F64Const(Ieee64::from(0x10_FFFF as f64)),
            Instruction::F64Gt,
            Instruction::I32Or,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::LocalGet(src_local),
            Instruction::I32TruncF64U,
            Instruction::LocalSet(cp),
          ]);
        } else {
          b.extend([
            Instruction::LocalGet(src_local),
            Instruction::LocalTee(cp),
            Instruction::I32Const(0x10_FFFF),
            Instruction::I32GtU,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
          ]);
        }
        b.extend([
          Instruction::LocalGet(cp),
          Instruction::I32Const(-0x800),
          Instruction::I32And,
          Instruction::I32Const(0xD800),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(cp),
          Instruction::I32Store(mem_i32(dst_off as u64)),
        ]);
      }
      CabiType::Number => {
        b.extend([
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(src_local),
          Instruction::F64Store(mem_f64(dst_off as u64)),
        ]);
      }
      CabiType::Resource { owned, .. } => {
        let state = b.i32();
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(12)),
          Instruction::LocalSet(state),
        ]);
        if *owned {
          b.extend([
            Instruction::LocalGet(state),
            Instruction::I32Const(1),
            Instruction::I32Ne,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::LocalGet(src_local),
            Instruction::I32Const(0),
            Instruction::I32Store(mem_i32(12)),
          ]);
        } else {
          b.extend([
            Instruction::LocalGet(state),
            Instruction::I32Eqz,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
          ]);
        }
        b.extend([
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::I32Store(mem_i32(dst_off as u64)),
        ]);
      }
      CabiType::Numeric(kind) => match kind {
        CalcitNumericRefinement::Float64 => {
          b.extend([
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(src_local),
            Instruction::F64Store(mem_f64(dst_off as u64)),
          ]);
        }
        CalcitNumericRefinement::Float32 => {
          b.extend([
            Instruction::LocalGet(src_local),
            Instruction::F32DemoteF64,
            Instruction::F64PromoteF32,
            Instruction::LocalGet(src_local),
            Instruction::F64Ne,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(src_local),
            Instruction::F32DemoteF64,
            Instruction::F32Store(mem_f32(dst_off as u64)),
          ]);
        }
        kind => {
          let (min_v, max_v) = match kind {
            CalcitNumericRefinement::Int8 => (-128.0, 127.0),
            CalcitNumericRefinement::UInt8 => (0.0, 255.0),
            CalcitNumericRefinement::Int16 => (-32_768.0, 32_767.0),
            CalcitNumericRefinement::UInt16 => (0.0, 65_535.0),
            CalcitNumericRefinement::Int32 => (i32::MIN as f64, i32::MAX as f64),
            CalcitNumericRefinement::UInt32 => (0.0, u32::MAX as f64),
            CalcitNumericRefinement::Char => (0.0, 0x10_FFFF as f64),
            CalcitNumericRefinement::Int64 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
            CalcitNumericRefinement::UInt64 => (0.0, 9_007_199_254_740_991.0),
            _ => unreachable!(),
          };
          b.extend([
            Instruction::LocalGet(src_local),
            Instruction::F64Const(Ieee64::from(min_v)),
            Instruction::F64Lt,
            Instruction::LocalGet(src_local),
            Instruction::F64Const(Ieee64::from(max_v)),
            Instruction::F64Gt,
            Instruction::I32Or,
            Instruction::LocalGet(src_local),
            Instruction::F64Trunc,
            Instruction::LocalGet(src_local),
            Instruction::F64Ne,
            Instruction::I32Or,
            Instruction::If(BlockType::Empty),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(src_local),
          ]);
          match kind {
            CalcitNumericRefinement::Int8 => {
              b.extend([Instruction::I32TruncF64S, Instruction::I32Store8(mem_u8(dst_off as u64))]);
            }
            CalcitNumericRefinement::UInt8 => {
              b.extend([Instruction::I32TruncF64U, Instruction::I32Store8(mem_u8(dst_off as u64))]);
            }
            CalcitNumericRefinement::Int16 => {
              b.extend([Instruction::I32TruncF64S, Instruction::I32Store16(mem_i16(dst_off as u64))]);
            }
            CalcitNumericRefinement::UInt16 => {
              b.extend([Instruction::I32TruncF64U, Instruction::I32Store16(mem_i16(dst_off as u64))]);
            }
            CalcitNumericRefinement::Int32 => {
              b.extend([Instruction::I32TruncF64S, Instruction::I32Store(mem_i32(dst_off as u64))]);
            }
            CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
              b.extend([Instruction::I32TruncF64U, Instruction::I32Store(mem_i32(dst_off as u64))]);
            }
            CalcitNumericRefinement::Int64 => {
              b.extend([Instruction::I64TruncF64S, Instruction::I64Store(mem_i64(dst_off as u64))]);
            }
            CalcitNumericRefinement::UInt64 => {
              b.extend([Instruction::I64TruncF64U, Instruction::I64Store(mem_i64(dst_off as u64))]);
            }
            _ => unreachable!(),
          }
        }
      },
      CabiType::String | CabiType::Buffer => {
        let len = b.i32();
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::LocalSet(len),
        ]);
        if own_cabi {
          let c_ptr = b.i32();
          b.extend([
            Instruction::LocalGet(len),
            Instruction::I32Eqz,
            Instruction::If(BlockType::Empty),
            Instruction::I32Const(1),
            Instruction::LocalSet(c_ptr),
            Instruction::Else,
            Instruction::I32Const(0),
            Instruction::I32Const(0),
            Instruction::I32Const(1),
            Instruction::LocalGet(len),
            Instruction::Call(realloc_idx),
            Instruction::LocalTee(c_ptr),
            Instruction::LocalGet(src_local),
            Instruction::I32Const(12),
            Instruction::I32Add,
            Instruction::LocalGet(len),
            Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
            Instruction::End,
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(c_ptr),
            Instruction::I32Store(mem_i32(dst_off as u64)),
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(len),
            Instruction::I32Store(mem_i32((dst_off + 4) as u64)),
          ]);
        } else {
          // Zero-copy borrow directly into Perceus `DESC_STRING` / `DESC_BUFFER` payload at `+12`!
          b.extend([
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(src_local),
            Instruction::I32Const(12),
            Instruction::I32Add,
            Instruction::I32Store(mem_i32(dst_off as u64)),
            Instruction::LocalGet(dst_addr),
            Instruction::LocalGet(len),
            Instruction::I32Store(mem_i32((dst_off + 4) as u64)),
          ]);
        }
      }
      CabiType::List(elem_cabi) => {
        let elem_ty = extract_list_elem_type(perceus_ty)
          .ok_or_else(|| PerceusCodegenError::new(owner, "expected List<T> in Canonical ABI lower"))?;
        let elem_clean = unwrap_schema_alias(elem_ty.as_ref()).unwrap_or(elem_ty);
        let elem_vt = wasm_val_type(elem_clean.as_ref());
        let stride = 8i32;
        let elem_layout = cabi_memory_layout(elem_cabi);

        let len = b.i32();
        let c_ptr = b.i32();
        let idx = b.i32();
        let elem_val = b.local(elem_vt);
        let elem_dst = b.i32();

        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::LocalTee(len),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::I32Eqz,
          Instruction::If(BlockType::Empty),
          Instruction::I32Const(elem_layout.alignment),
          Instruction::LocalSet(c_ptr),
          Instruction::Else,
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(elem_layout.alignment),
          Instruction::LocalGet(len),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::Call(realloc_idx),
          Instruction::LocalSet(c_ptr),
          Instruction::End,
          Instruction::I32Const(0),
          Instruction::LocalSet(idx),
          Instruction::Block(BlockType::Empty),
          Instruction::Loop(BlockType::Empty),
          Instruction::LocalGet(idx),
          Instruction::LocalGet(len),
          Instruction::I32GeU,
          Instruction::BrIf(1),
          Instruction::LocalGet(src_local),
          Instruction::LocalGet(idx),
          Instruction::I32Const(stride),
          Instruction::I32Mul,
          Instruction::I32Add,
        ]);
        b.emit(if elem_vt == ValType::F64 {
          Instruction::F64Load(mem_f64(16))
        } else {
          Instruction::I32Load(mem_i32(16))
        });
        b.extend([
          Instruction::LocalSet(elem_val),
          Instruction::LocalGet(c_ptr),
          Instruction::LocalGet(idx),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::LocalSet(elem_dst),
        ]);
        self.emit_lower_perceus_to_mem(owner, b, env, elem_cabi, elem_clean.as_ref(), elem_val, elem_dst, 0, true)?;
        b.extend([
          Instruction::LocalGet(idx),
          Instruction::I32Const(1),
          Instruction::I32Add,
          Instruction::LocalSet(idx),
          Instruction::Br(0),
          Instruction::End,
          Instruction::End,
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(c_ptr),
          Instruction::I32Store(mem_i32(dst_off as u64)),
          Instruction::LocalGet(dst_addr),
          Instruction::LocalGet(len),
          Instruction::I32Store(mem_i32((dst_off + 4) as u64)),
        ]);
      }
      CabiType::Tuple(wit_items) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let CalcitTypeAnnotation::Tuple(slots) = p_target else {
          return Err(PerceusCodegenError::new(
            owner,
            "expected Tuple Perceus type in Canonical ABI lower",
          ));
        };
        let (_, offsets) = cabi_fields_layout(wit_items.iter());
        for (i, ((item_cabi, off), slot_ty)) in wit_items.iter().zip(offsets).zip(slots.iter()).enumerate() {
          let f_off = 16 + (i as u64) * 8;
          let fvt = wasm_val_type(slot_ty.as_ref());
          let fv = b.local(fvt);
          b.emit(Instruction::LocalGet(src_local));
          b.emit(if fvt == ValType::F64 {
            Instruction::F64Load(mem_f64(f_off))
          } else {
            Instruction::I32Load(mem_i32(f_off))
          });
          b.emit(Instruction::LocalSet(fv));
          self.emit_lower_perceus_to_mem(owner, b, env, item_cabi, slot_ty.as_ref(), fv, dst_addr, dst_off + off, own_cabi)?;
        }
      }
      CabiType::Struct { wit_fields, .. } => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let s_layout = env
          .registry
          .lookup_struct_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing StructLayout in Canonical ABI lower"))?;
        let (_, field_tys) = subst_struct_fields(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing StructTemplate in Canonical ABI lower"))?;
        let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
        for ((f_tag, f_cabi), off) in wit_fields.iter().zip(offsets) {
          let f_idx = s_layout
            .fields
            .iter()
            .position(|f| f.tag == *f_tag)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing struct field in Canonical ABI lower"))?;
          let sf = &s_layout.fields[f_idx];
          let (_, f_ty) = field_tys
            .iter()
            .find(|(t, _)| t == f_tag)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing struct field type in Canonical ABI lower"))?;
          let f_off = 8 + (f_idx as u64) * 8;
          let fv = b.local(sf.val_type);
          b.emit(Instruction::LocalGet(src_local));
          b.emit(if sf.val_type == ValType::F64 {
            Instruction::F64Load(mem_f64(f_off))
          } else {
            Instruction::I32Load(mem_i32(f_off))
          });
          b.emit(Instruction::LocalSet(fv));
          self.emit_lower_perceus_to_mem(owner, b, env, f_cabi, f_ty.as_ref(), fv, dst_addr, dst_off + off, own_cabi)?;
        }
      }
      CabiType::Option(inner_cabi) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Option EnumLayout in Canonical ABI lower"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Option EnumTemplate in Canonical ABI lower"))?;
        let some_idx = e_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0);
        let inner_ty = var_tys[some_idx].1[0].clone();
        let some_off = 16u64;
        let some_vt = wasm_val_type(inner_ty.as_ref());
        let cases = [vec![], vec![(**inner_cabi).clone()]];
        let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
        let pv = b.local(some_vt);
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::I32Const(some_idx as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(dst_addr),
          Instruction::I32Const(1),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
          Instruction::LocalGet(src_local),
        ]);
        b.emit(if some_vt == ValType::F64 {
          Instruction::F64Load(mem_f64(some_off))
        } else {
          Instruction::I32Load(mem_i32(some_off))
        });
        b.emit(Instruction::LocalSet(pv));
        self.emit_lower_perceus_to_mem(
          owner,
          b,
          env,
          inner_cabi,
          inner_ty.as_ref(),
          pv,
          dst_addr,
          dst_off + payload_off,
          own_cabi,
        )?;
        b.extend([
          Instruction::Else,
          Instruction::LocalGet(dst_addr),
          Instruction::I32Const(0),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
          Instruction::End,
        ]);
      }
      CabiType::Result(ok_cabi, err_cabi) => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Result EnumLayout in Canonical ABI lower"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing Result EnumTemplate in Canonical ABI lower"))?;
        let ok_idx = e_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0);
        let err_idx = e_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1);
        let ok_ty = var_tys[ok_idx].1[0].clone();
        let err_ty = var_tys[err_idx].1[0].clone();
        let ok_off = 16u64;
        let err_off = 16u64;
        let ok_vt = wasm_val_type(ok_ty.as_ref());
        let err_vt = wasm_val_type(err_ty.as_ref());
        let cases = [vec![(**ok_cabi).clone()], vec![(**err_cabi).clone()]];
        let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
        let ok_v = b.local(ok_vt);
        let err_v = b.local(err_vt);
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::I32Const(ok_idx as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(dst_addr),
          Instruction::I32Const(0),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
          Instruction::LocalGet(src_local),
        ]);
        b.emit(if ok_vt == ValType::F64 {
          Instruction::F64Load(mem_f64(ok_off))
        } else {
          Instruction::I32Load(mem_i32(ok_off))
        });
        b.emit(Instruction::LocalSet(ok_v));
        self.emit_lower_perceus_to_mem(
          owner,
          b,
          env,
          ok_cabi,
          ok_ty.as_ref(),
          ok_v,
          dst_addr,
          dst_off + payload_off,
          own_cabi,
        )?;
        b.extend([
          Instruction::Else,
          Instruction::LocalGet(dst_addr),
          Instruction::I32Const(1),
          Instruction::I32Store8(mem_u8(dst_off as u64)),
          Instruction::LocalGet(src_local),
        ]);
        b.emit(if err_vt == ValType::F64 {
          Instruction::F64Load(mem_f64(err_off))
        } else {
          Instruction::I32Load(mem_i32(err_off))
        });
        b.emit(Instruction::LocalSet(err_v));
        self.emit_lower_perceus_to_mem(
          owner,
          b,
          env,
          err_cabi,
          err_ty.as_ref(),
          err_v,
          dst_addr,
          dst_off + payload_off,
          own_cabi,
        )?;
        b.emit(Instruction::End);
      }
      CabiType::Enum { wit_variants, .. } => {
        let p_clean = unwrap_schema_alias(perceus_ty);
        let p_target = p_clean.as_deref().unwrap_or(perceus_ty);
        let e_layout = env
          .registry
          .lookup_enum_spec(None, p_target, None)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing EnumLayout in Canonical ABI lower"))?;
        let (_, var_tys) = subst_enum_variants(env.registry, None, p_target)
          .ok_or_else(|| PerceusCodegenError::new(owner, "missing EnumTemplate in Canonical ABI lower"))?;
        let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
        let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(&cases);
        let disc_sz = cabi_enum_discrim_size(wit_variants.len());
        let p_tag = b.i32();
        b.extend([
          Instruction::LocalGet(src_local),
          Instruction::I32Load(mem_i32(8)),
          Instruction::LocalSet(p_tag),
        ]);
        for (wit_idx, ((v_tag, v_cabi_payloads), (_, p_offsets))) in wit_variants.iter().zip(payloads_layout).enumerate() {
          let p_idx = e_layout
            .resolve_variant_index(v_tag, None)
            .ok_or_else(|| PerceusCodegenError::new(owner, "missing enum variant in Canonical ABI lower"))?;
          let p_types = &var_tys[p_idx].1;
          b.extend([
            Instruction::LocalGet(p_tag),
            Instruction::I32Const(p_idx as i32),
            Instruction::I32Eq,
            Instruction::If(BlockType::Empty),
            Instruction::LocalGet(dst_addr),
            Instruction::I32Const(wit_idx as i32),
          ]);
          b.emit(match disc_sz {
            1 => Instruction::I32Store8(mem_u8(dst_off as u64)),
            2 => Instruction::I32Store16(mem_i16(dst_off as u64)),
            _ => Instruction::I32Store(mem_i32(dst_off as u64)),
          });
          for (j, ((pc, off), pt)) in v_cabi_payloads.iter().zip(p_offsets).zip(p_types).enumerate() {
            let poff = 16 + (j as u64) * 8;
            let pvt = wasm_val_type(pt.as_ref());
            let fv = b.local(pvt);
            b.emit(Instruction::LocalGet(src_local));
            b.emit(if pvt == ValType::F64 {
              Instruction::F64Load(mem_f64(poff))
            } else {
              Instruction::I32Load(mem_i32(poff))
            });
            b.emit(Instruction::LocalSet(fv));
            self.emit_lower_perceus_to_mem(owner, b, env, pc, pt.as_ref(), fv, dst_addr, dst_off + payload_off + off, own_cabi)?;
          }
          b.emit(Instruction::End);
        }
      }
    }
    Ok(())
  }

  /// Load flat Canonical ABI values from memory `src_addr + src_off` onto the WASM stack.
  fn emit_load_mem_to_flat_stack(
    &self,
    b: &mut RawFnBuilder,
    ty: &CabiType,
    target_flat_types: &[ValType],
    src_addr: u32,
    src_off: i32,
  ) {
    let actual_types = cabi_flat_types(ty);
    match ty {
      CabiType::Unit => {}
      CabiType::Bool => {
        b.extend([Instruction::LocalGet(src_addr), Instruction::I32Load8U(mem_u8(src_off as u64))]);
        emit_flat_convert(b, actual_types[0], target_flat_types[0]);
      }
      CabiType::Char | CabiType::Resource { .. } => {
        b.extend([Instruction::LocalGet(src_addr), Instruction::I32Load(mem_i32(src_off as u64))]);
        emit_flat_convert(b, actual_types[0], target_flat_types[0]);
      }
      CabiType::Number => {
        b.extend([Instruction::LocalGet(src_addr), Instruction::F64Load(mem_f64(src_off as u64))]);
        emit_flat_convert(b, actual_types[0], target_flat_types[0]);
      }
      CabiType::Numeric(kind) => {
        b.emit(Instruction::LocalGet(src_addr));
        b.emit(match kind {
          CalcitNumericRefinement::Int8 => Instruction::I32Load8S(mem_u8(src_off as u64)),
          CalcitNumericRefinement::UInt8 => Instruction::I32Load8U(mem_u8(src_off as u64)),
          CalcitNumericRefinement::Int16 => Instruction::I32Load16S(mem_i16(src_off as u64)),
          CalcitNumericRefinement::UInt16 => Instruction::I32Load16U(mem_i16(src_off as u64)),
          CalcitNumericRefinement::Int32 | CalcitNumericRefinement::UInt32 | CalcitNumericRefinement::Char => {
            Instruction::I32Load(mem_i32(src_off as u64))
          }
          CalcitNumericRefinement::Int64 | CalcitNumericRefinement::UInt64 => Instruction::I64Load(mem_i64(src_off as u64)),
          CalcitNumericRefinement::Float32 => Instruction::F32Load(mem_f32(src_off as u64)),
          CalcitNumericRefinement::Float64 => Instruction::F64Load(mem_f64(src_off as u64)),
        });
        emit_flat_convert(b, actual_types[0], target_flat_types[0]);
      }
      CabiType::String | CabiType::Buffer | CabiType::List(_) => {
        for k in 0..2 {
          b.extend([
            Instruction::LocalGet(src_addr),
            Instruction::I32Load(mem_i32((src_off + (k as i32) * 4) as u64)),
          ]);
          emit_flat_convert(b, actual_types[k], target_flat_types[k]);
        }
      }
      CabiType::Tuple(items) => {
        let (_, offsets) = cabi_fields_layout(items.iter());
        let mut cursor = 0usize;
        for (it, off) in items.iter().zip(offsets) {
          let n = cabi_flat_types(it).len();
          self.emit_load_mem_to_flat_stack(b, it, &target_flat_types[cursor..cursor + n], src_addr, src_off + off);
          cursor += n;
        }
      }
      CabiType::Struct { wit_fields, .. } => {
        let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
        let mut cursor = 0usize;
        for ((_, ft), off) in wit_fields.iter().zip(offsets) {
          let n = cabi_flat_types(ft).len();
          self.emit_load_mem_to_flat_stack(b, ft, &target_flat_types[cursor..cursor + n], src_addr, src_off + off);
          cursor += n;
        }
      }
      CabiType::Option(inner) => {
        let cases = [vec![], vec![(**inner).clone()]];
        self.emit_load_variant_mem_to_flat_stack(b, &cases, target_flat_types, src_addr, src_off);
      }
      CabiType::Result(ok, err) => {
        let cases = [vec![(**ok).clone()], vec![(**err).clone()]];
        self.emit_load_variant_mem_to_flat_stack(b, &cases, target_flat_types, src_addr, src_off);
      }
      CabiType::Enum { wit_variants, .. } => {
        let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
        self.emit_load_variant_mem_to_flat_stack(b, &cases, target_flat_types, src_addr, src_off);
      }
    }
  }

  fn emit_load_variant_mem_to_flat_stack(
    &self,
    b: &mut RawFnBuilder,
    cases: &[Vec<CabiType>],
    target_flat_types: &[ValType],
    src_addr: u32,
    src_off: i32,
  ) {
    let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(cases);
    let disc_sz = cabi_enum_discrim_size(cases.len());
    let mut out_locals = Vec::with_capacity(target_flat_types.len());
    for &vt in target_flat_types {
      let loc = b.local(vt);
      emit_flat_zero(b, vt);
      b.emit(Instruction::LocalSet(loc));
      out_locals.push(loc);
    }
    let disc = b.i32();
    b.emit(Instruction::LocalGet(src_addr));
    b.emit(match disc_sz {
      1 => Instruction::I32Load8U(mem_u8(src_off as u64)),
      2 => Instruction::I32Load16U(mem_i16(src_off as u64)),
      _ => Instruction::I32Load(mem_i32(src_off as u64)),
    });
    b.emit(Instruction::LocalTee(disc));
    emit_flat_convert(b, ValType::I32, target_flat_types[0]);
    b.emit(Instruction::LocalSet(out_locals[0]));

    for (c_idx, (case_fields, (_, offsets))) in cases.iter().zip(payloads_layout).enumerate() {
      if !case_fields.is_empty() {
        b.extend([
          Instruction::LocalGet(disc),
          Instruction::I32Const(c_idx as i32),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
        ]);
        let mut cursor = 1usize;
        for (ft, off) in case_fields.iter().zip(offsets) {
          let n = cabi_flat_types(ft).len();
          self.emit_load_mem_to_flat_stack(b, ft, &target_flat_types[cursor..cursor + n], src_addr, src_off + payload_off + off);
          for k in (0..n).rev() {
            b.emit(Instruction::LocalSet(out_locals[cursor + k]));
          }
          cursor += n;
        }
        b.emit(Instruction::End);
      }
    }
    for loc in out_locals {
      b.emit(Instruction::LocalGet(loc));
    }
  }

  fn build_cabi_export_adapter_fn(
    &self,
    adapter: &CabiExportAdapter,
    env: &CompileEnv<'_>,
    _type_sec: &mut TypeSection,
    _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
  ) -> Result<Function, PerceusCodegenError> {
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let user_info = &env.user_fns[&(adapter.target_ns.clone(), adapter.target_def.clone())];
    let (wasm_params, _) = cabi_export_wasm_sig(adapter);
    let mut b = RawFnBuilder::new(wasm_params.len() as u32);
    if let Some(init_idx) = env.init_globals_func_idx {
      b.emit(Instruction::Call(init_idx));
    }

    // 1. Lift parameters into Perceus locals.
    let all_flat_params: Vec<ValType> = adapter.params.iter().flat_map(|(t, _)| cabi_flat_types(t)).collect();
    let mut perceus_args = Vec::with_capacity(adapter.params.len());
    if all_flat_params.len() > CABI_MAX_FLAT_PARAMS {
      // Param 0 is an indirect pointer to the tuple of parameters in linear memory (host-allocated via `cabi_realloc`).
      let param_types_only: Vec<CabiType> = adapter.params.iter().map(|(t, _)| t.clone()).collect();
      let (params_layout, offsets) = cabi_fields_layout(param_types_only.iter());
      if params_layout.alignment > 1 {
        b.extend([
          Instruction::LocalGet(0),
          Instruction::I32Const(params_layout.alignment - 1),
          Instruction::I32And,
          Instruction::If(BlockType::Empty),
          Instruction::Unreachable,
          Instruction::End,
        ]);
      }
      b.extend([
        Instruction::LocalGet(0),
        Instruction::I64ExtendI32U,
        Instruction::I64Const(i64::from(params_layout.size)),
        Instruction::I64Add,
        Instruction::MemorySize(0),
        Instruction::I64ExtendI32U,
        Instruction::I64Const(16),
        Instruction::I64Shl,
        Instruction::I64GtU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
      ]);
      for ((p_cabi, p_ty), off) in adapter.params.iter().zip(offsets) {
        let lv = self.emit_lift_cabi_from_mem(&adapter.owner, &mut b, env, p_cabi, p_ty.as_ref(), 0, off, true)?;
        perceus_args.push(lv);
      }
      if params_layout.size > 0 {
        b.extend([
          Instruction::LocalGet(0),
          Instruction::I32Const(params_layout.size),
          Instruction::Call(free_idx),
        ]);
      }
    } else {
      let mut flat_cursor = 0u32;
      for (p_cabi, p_ty) in &adapter.params {
        let p_flat = cabi_flat_types(p_cabi);
        let p_layout = cabi_memory_layout(p_cabi);
        if p_layout.size == 0 {
          let zero_loc = b.i32();
          b.extend([Instruction::I32Const(0), Instruction::LocalSet(zero_loc)]);
          perceus_args.push(zero_loc);
        } else {
          let scratch = b.i32();
          b.extend([
            Instruction::I32Const(0),
            Instruction::I32Const(0),
            Instruction::I32Const(p_layout.alignment),
            Instruction::I32Const(p_layout.size),
            Instruction::Call(realloc_idx),
            Instruction::LocalSet(scratch),
          ]);
          let flat_locs: Vec<u32> = (flat_cursor..flat_cursor + (p_flat.len() as u32)).collect();
          self.emit_store_flat_to_mem(&mut b, p_cabi, &flat_locs, &p_flat, scratch, 0);
          let lv = self.emit_lift_cabi_from_mem(&adapter.owner, &mut b, env, p_cabi, p_ty.as_ref(), scratch, 0, true)?;
          b.extend([
            Instruction::LocalGet(scratch),
            Instruction::I32Const(p_layout.size),
            Instruction::Call(free_idx),
          ]);
          perceus_args.push(lv);
        }
        flat_cursor += p_flat.len() as u32;
      }
    }

    // 2. Call user Perceus function (consumes owned heap `perceus_args`, borrows `@borrow` params).
    for &arg_loc in &perceus_args {
      b.emit(Instruction::LocalGet(arg_loc));
    }
    b.emit(Instruction::Call(user_info.func_idx));
    let ret_loc = b.local(user_info.ret_type);
    b.emit(Instruction::LocalSet(ret_loc));
    for (i, &arg_loc) in perceus_args.iter().enumerate() {
      if user_info.borrowed_heap_params.get(i).copied().unwrap_or(false) {
        b.extend([Instruction::LocalGet(arg_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
    }

    // 3. Lower Perceus return value to Canonical ABI and `$rc_drop` the Perceus return value.
    let (res_cabi, res_ty) = &adapter.result;
    let res_is_heap = classify_ownership(res_ty.as_ref()).is_heap_managed() && user_info.ret_type == ValType::I32;
    let flat_res = cabi_flat_types(res_cabi);
    let res_layout = cabi_memory_layout(res_cabi);

    if adapter.is_async {
      let task_ret_idx = adapter.task_return_import_idx.expect("async export task_return");
      if flat_res.is_empty() {
        if res_is_heap {
          b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
        }
        b.emit(Instruction::Call(task_ret_idx));
      } else {
        let scratch = b.i32();
        b.extend([
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(res_layout.alignment),
          Instruction::I32Const(res_layout.size),
          Instruction::Call(realloc_idx),
          Instruction::LocalSet(scratch),
        ]);
        self.emit_lower_perceus_to_mem(&adapter.owner, &mut b, env, res_cabi, res_ty.as_ref(), ret_loc, scratch, 0, true)?;
        if res_is_heap {
          b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
        }
        if flat_res.len() <= CABI_MAX_FLAT_PARAMS {
          self.emit_load_mem_to_flat_stack(&mut b, res_cabi, &flat_res, scratch, 0);
        } else {
          b.emit(Instruction::LocalGet(scratch));
        }
        b.emit(Instruction::Call(task_ret_idx));
        if let Some(&drop_fn) = self.cabi_drop_fns.get(res_cabi) {
          b.extend([Instruction::LocalGet(scratch), Instruction::Call(drop_fn)]);
        }
        if res_layout.size > 0 {
          b.extend([
            Instruction::LocalGet(scratch),
            Instruction::I32Const(res_layout.size),
            Instruction::Call(free_idx),
          ]);
        }
      }
    } else if flat_res.is_empty() {
      if res_is_heap {
        b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
    } else if flat_res.len() <= CABI_MAX_FLAT_RESULTS {
      let scratch = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(res_layout.alignment),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(scratch),
      ]);
      self.emit_lower_perceus_to_mem(&adapter.owner, &mut b, env, res_cabi, res_ty.as_ref(), ret_loc, scratch, 0, true)?;
      if res_is_heap {
        b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
      self.emit_load_mem_to_flat_stack(&mut b, res_cabi, &flat_res, scratch, 0);
      b.extend([
        Instruction::LocalGet(scratch),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(free_idx),
      ]);
    } else {
      // Indirect `retptr` returned to host, reclaimed when host invokes `cabi_post_<symbol>(retptr)`.
      let retptr = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(res_layout.alignment),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(retptr),
      ]);
      self.emit_lower_perceus_to_mem(&adapter.owner, &mut b, env, res_cabi, res_ty.as_ref(), ret_loc, retptr, 0, true)?;
      if res_is_heap {
        b.extend([Instruction::LocalGet(ret_loc), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
      b.emit(Instruction::LocalGet(retptr));
    }

    Ok(b.finish())
  }

  /// Build `[step, entry, callback]` stackless Canonical ABI functions for a scoped
  /// async `ReadableByteStream` Component export (`[async-lift]` + `[callback][async-lift]`).
  fn build_cabi_stream_export_fns(&self, adapter: &CabiExportAdapter, env: &CompileEnv<'_>) -> [Function; 3] {
    const STREAM_STATE_HANDLE: u64 = 0;
    const STREAM_STATE_WAITABLE_SET: u64 = 4;
    const STREAM_STATE_CHUNK_PTR: u64 = 8;
    const STREAM_STATE_TOTAL: u64 = 12;
    const STREAM_STATE_CANCEL_REQUESTED: u64 = 16;
    const STREAM_STATE_SIZE: i32 = 20;

    let sc = adapter.stream_consumer.as_ref().expect("stream consumer");
    let handler_idx = env.user_fns[&(sc.handler_ns.clone(), sc.handler_def.clone())].func_idx;
    let task_ret_idx = adapter.task_return_import_idx.expect("stream task_return");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let w_join = self.imp("$root", "[waitable-join]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let ctx_get = self.imp("$root", "[context-get-0]");
    let ctx_set = self.imp("$root", "[context-set-0]");
    let task_cancel = self.imp("[export]$root", "[task-cancel]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let buf_copy_idx = self.fn_buf_from_cabi.expect("buf_from_cabi");

    let emit_cleanup = |b: &mut RawFnBuilder, state_loc: u32| {
      b.extend([
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
        Instruction::Call(sc.stream_drop_readable_idx),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
        Instruction::Call(ws_drop),
        Instruction::I32Const(0),
        Instruction::Call(ctx_set),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
        Instruction::I32Const(sc.max_chunk_bytes as i32),
        Instruction::Call(free_idx),
        Instruction::LocalGet(state_loc),
        Instruction::I32Const(STREAM_STATE_SIZE),
        Instruction::Call(free_idx),
      ]);
    };

    let emit_task_ret = |b: &mut RawFnBuilder, disc: i32, err_var: i32| {
      b.extend([
        Instruction::I32Const(disc),
        Instruction::I32Const(err_var),
        Instruction::Call(task_ret_idx),
        Instruction::I32Const(0),
        Instruction::Return,
      ]);
    };

    // 1. `step(state: i32, return_code: i32) -> i32`
    let mut sb = RawFnBuilder::new(2);
    let kind = sb.i32();
    let count = sb.i32();
    let total = sb.i32();
    let continue_reading = sb.i32();
    let read_len = sb.i32();
    sb.extend([
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::I32Const(4),
      Instruction::I32Shl,
      Instruction::I32Const(2),
      Instruction::I32Or,
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::I32Const(0x0f),
      Instruction::I32And,
      Instruction::LocalTee(kind),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalSet(count),
      Instruction::I32Const(1),
      Instruction::LocalSet(continue_reading),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalSet(total),
      Instruction::LocalGet(count),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 0, 0);
    sb.extend([
      Instruction::Else,
      Instruction::LocalGet(total),
      Instruction::LocalGet(count),
      Instruction::I32Add,
      Instruction::LocalTee(total),
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 1, sc.total_limit_variant as i32);
    sb.extend([
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::LocalGet(total),
      Instruction::I32Store(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(count),
      Instruction::Call(buf_copy_idx),
      Instruction::Call(handler_idx),
      Instruction::LocalTee(continue_reading),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::LocalGet(continue_reading),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 0, 0);
    sb.extend([
      Instruction::End,
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::LocalGet(total),
      Instruction::I32Sub,
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::I32LtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::LocalGet(total),
      Instruction::I32Sub,
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::Else,
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::End,
      Instruction::LocalSet(read_len),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(read_len),
      Instruction::Call(sc.stream_read_idx),
      Instruction::LocalSet(1),
      Instruction::Br(0),
      Instruction::End,
      Instruction::Unreachable,
    ]);

    // 2. `entry(handle: i32) -> i32`
    let mut eb = RawFnBuilder::new(1);
    let state = eb.i32();
    let ws = eb.i32();
    let chunk_ptr = eb.i32();
    if let Some(init_idx) = env.init_globals_func_idx {
      eb.emit(Instruction::Call(init_idx));
    }
    eb.extend([
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::LocalGet(0),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(chunk_ptr),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(STREAM_STATE_SIZE),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(state),
      Instruction::LocalGet(state),
      Instruction::LocalGet(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::LocalGet(state),
      Instruction::LocalGet(ws),
      Instruction::I32Store(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::LocalGet(state),
      Instruction::LocalGet(chunk_ptr),
      Instruction::I32Store(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(state),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalGet(state),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::LocalGet(state),
      Instruction::Call(ctx_set),
      Instruction::LocalGet(state),
      Instruction::LocalGet(0),
      Instruction::LocalGet(chunk_ptr),
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::Call(sc.stream_read_idx),
      Instruction::Call(sc.step_func_idx),
    ]);

    // 3. `callback(event_code: i32, p1: i32, p2: i32) -> i32`
    let mut cb = RawFnBuilder::new(3);
    let cb_state = cb.i32();
    let cancel_status = cb.i32();
    cb.extend([
      Instruction::Call(ctx_get),
      Instruction::LocalTee(cb_state),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut cb, cb_state);
    cb.extend([
      Instruction::Call(task_cancel),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Const(6),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cb_state),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::Call(sc.stream_cancel_read_idx),
      Instruction::LocalTee(cancel_status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::I32Const(4),
      Instruction::I32Shl,
      Instruction::I32Const(2),
      Instruction::I32Or,
      Instruction::Return,
      Instruction::End,
    ]);
    emit_cleanup(&mut cb, cb_state);
    cb.extend([
      Instruction::Call(task_cancel),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(cb_state),
      Instruction::LocalGet(2),
      Instruction::Call(sc.step_func_idx),
    ]);

    [sb.finish(), eb.finish(), cb.finish()]
  }

  /// Build the Perceus-callable wrapper function for `defwasm-import`:
  /// lowers Perceus arguments (zero-copy `(ptr + 12, len)` for flat borrowed `String`/`Buffer`!),
  /// calls the Canonical ABI host import, `$rc_drop`s Perceus heap params, frees temporary scratch,
  /// and lifts the host return value into a Perceus value.
  pub(crate) fn build_wasm_import_wrapper_fn(
    &self,
    owner: &str,
    perceus_fn: &PerceusFn,
    env: &CompileEnv<'_>,
    _type_sec: &mut TypeSection,
    _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
  ) -> Result<Function, PerceusCodegenError> {
    let Some(adapter) = self.import_adapters.get(owner) else {
      // Unreferenced `defwasm-import` was validated and pruned from host imports; emit unreachable stub.
      let mut b = RawFnBuilder::new(perceus_fn.params.len() as u32);
      b.emit(Instruction::Unreachable);
      return Ok(b.finish());
    };
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    let mut b = RawFnBuilder::new(perceus_fn.params.len() as u32);
    let all_flat_params: Vec<ValType> = adapter.params.iter().flat_map(|(t, _)| cabi_flat_types(t)).collect();
    let flat_results = cabi_flat_types(&adapter.result.0);
    let res_layout = cabi_memory_layout(&adapter.result.0);

    let mut temp_scratches: Vec<(u32, i32, Option<u32>)> = Vec::new();
    let mut call_arg_locals: Vec<u32> = Vec::new();

    let max_flat_params = if adapter.is_async { 4 } else { CABI_MAX_FLAT_PARAMS };
    if all_flat_params.len() > max_flat_params {
      let param_cabi_only: Vec<CabiType> = adapter.params.iter().map(|(t, _)| t.clone()).collect();
      let (p_layout, offsets) = cabi_fields_layout(param_cabi_only.iter());
      let arg_ptr = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(p_layout.alignment),
        Instruction::I32Const(p_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(arg_ptr),
      ]);
      for (i, ((p_cabi, p_ty), off)) in adapter.params.iter().zip(offsets).enumerate() {
        let own_inner = !matches!(p_cabi, CabiType::String | CabiType::Buffer);
        self.emit_lower_perceus_to_mem(owner, &mut b, env, p_cabi, p_ty.as_ref(), i as u32, arg_ptr, off, own_inner)?;
        if own_inner && let Some(&drop_fn) = self.cabi_drop_fns.get(p_cabi) {
          let field_addr = b.i32();
          b.extend([
            Instruction::LocalGet(arg_ptr),
            Instruction::I32Const(off),
            Instruction::I32Add,
            Instruction::LocalSet(field_addr),
          ]);
          temp_scratches.push((field_addr, 0, Some(drop_fn)));
        }
      }
      temp_scratches.push((arg_ptr, p_layout.size, None));
      call_arg_locals.push(arg_ptr);
    } else {
      for (i, (p_cabi, p_ty)) in adapter.params.iter().enumerate() {
        let param_loc = i as u32;
        match p_cabi {
          CabiType::Unit => {}
          CabiType::String | CabiType::Buffer => {
            // Zero-copy `(param_loc + 12, byte_len)` directly from Perceus object!
            let p_ptr = b.i32();
            let p_len = b.i32();
            b.extend([
              Instruction::LocalGet(param_loc),
              Instruction::I32Const(12),
              Instruction::I32Add,
              Instruction::LocalSet(p_ptr),
              Instruction::LocalGet(param_loc),
              Instruction::I32Load(mem_i32(8)),
              Instruction::LocalSet(p_len),
            ]);
            call_arg_locals.push(p_ptr);
            call_arg_locals.push(p_len);
          }
          _ => {
            let p_flat = cabi_flat_types(p_cabi);
            let p_layout = cabi_memory_layout(p_cabi);
            let scratch = b.i32();
            b.extend([
              Instruction::I32Const(0),
              Instruction::I32Const(0),
              Instruction::I32Const(p_layout.alignment),
              Instruction::I32Const(p_layout.size),
              Instruction::Call(realloc_idx),
              Instruction::LocalSet(scratch),
            ]);
            self.emit_lower_perceus_to_mem(owner, &mut b, env, p_cabi, p_ty.as_ref(), param_loc, scratch, 0, true)?;
            self.emit_load_mem_to_flat_stack(&mut b, p_cabi, &p_flat, scratch, 0);
            let mut flocs = Vec::with_capacity(p_flat.len());
            for &vt in &p_flat {
              flocs.push(b.local(vt));
            }
            for &fl in flocs.iter().rev() {
              b.emit(Instruction::LocalSet(fl));
            }
            call_arg_locals.extend(flocs);
            let drop_opt = self.cabi_drop_fns.get(p_cabi).copied();
            temp_scratches.push((scratch, p_layout.size, drop_opt));
          }
        }
      }
    }

    let retptr_opt = if adapter.is_async {
      if matches!(adapter.result.0, CabiType::Unit) {
        None
      } else {
        let rp = b.i32();
        b.extend([
          Instruction::I32Const(0),
          Instruction::I32Const(0),
          Instruction::I32Const(res_layout.alignment),
          Instruction::I32Const(res_layout.size),
          Instruction::Call(realloc_idx),
          Instruction::LocalSet(rp),
        ]);
        call_arg_locals.push(rp);
        Some(rp)
      }
    } else if flat_results.len() > CABI_MAX_FLAT_RESULTS {
      let rp = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(res_layout.alignment),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(rp),
      ]);
      call_arg_locals.push(rp);
      Some(rp)
    } else {
      None
    };

    for loc in call_arg_locals {
      b.emit(Instruction::LocalGet(loc));
    }
    b.emit(Instruction::Call(adapter.host_import_idx));

    let flat_ret_loc = if adapter.is_async {
      let status = b.i32();
      let status_kind = b.i32();
      let subtask = b.i32();
      let ws = b.i32();
      let event_ptr = b.i32();
      let subtask_state = b.i32();
      let ws_new = self.imp("$root", "[waitable-set-new]");
      let ws_wait = self.imp("$root", "[waitable-set-wait]");
      let ws_drop = self.imp("$root", "[waitable-set-drop]");
      let w_join = self.imp("$root", "[waitable-join]");
      let sub_drop = self.imp("$root", "[subtask-drop]");
      b.extend([
        Instruction::LocalTee(status),
        Instruction::I32Const(0x0f),
        Instruction::I32And,
        Instruction::LocalSet(status_kind),
        Instruction::LocalGet(status_kind),
        Instruction::I32Const(2),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(status),
        Instruction::I32Const(2),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::Else,
        Instruction::LocalGet(status_kind),
        Instruction::I32Const(1),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(status),
        Instruction::I32Const(4),
        Instruction::I32ShrU,
        Instruction::LocalTee(subtask),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::Call(ws_new),
        Instruction::LocalSet(ws),
        Instruction::LocalGet(subtask),
        Instruction::LocalGet(ws),
        Instruction::Call(w_join),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(8),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(event_ptr),
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(ws),
        Instruction::LocalGet(event_ptr),
        Instruction::Call(ws_wait),
        Instruction::I32Const(1),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event_ptr),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalGet(subtask),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event_ptr),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalTee(subtask_state),
        Instruction::I32Const(2),
        Instruction::I32Eq,
        Instruction::BrIf(1),
        Instruction::LocalGet(subtask_state),
        Instruction::I32Const(1),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(subtask),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::LocalGet(subtask),
        Instruction::Call(sub_drop),
        Instruction::LocalGet(ws),
        Instruction::Call(ws_drop),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
        Instruction::LocalGet(event_ptr),
        Instruction::I32Const(8),
        Instruction::Call(free_idx),
        Instruction::LocalGet(subtask),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::LocalGet(subtask),
        Instruction::Call(sub_drop),
        Instruction::LocalGet(ws),
        Instruction::Call(ws_drop),
        Instruction::End,
      ]);
      None
    } else if flat_results.len() == 1 {
      let rl = b.local(flat_results[0]);
      b.emit(Instruction::LocalSet(rl));
      Some(rl)
    } else {
      None
    };

    // Reclaim temporary lowered CABI buffers and `$rc_drop` Perceus heap parameter locals.
    for (addr_loc, sz, drop_opt) in temp_scratches {
      if let Some(d_idx) = drop_opt {
        b.extend([Instruction::LocalGet(addr_loc), Instruction::Call(d_idx)]);
      }
      if sz > 0 {
        b.extend([
          Instruction::LocalGet(addr_loc),
          Instruction::I32Const(sz),
          Instruction::Call(free_idx),
        ]);
      }
    }
    for (i, p) in perceus_fn.params.iter().enumerate() {
      if classify_ownership(p.ty.as_ref()).is_heap_managed() && wasm_val_type(p.ty.as_ref()) == ValType::I32 {
        b.extend([Instruction::LocalGet(i as u32), Instruction::Call(env.import_offset + FN_RC_DROP)]);
      }
    }

    // Lift host return value into Perceus representation.
    let (res_cabi, res_ty) = &adapter.result;
    if flat_results.is_empty() {
      b.emit(Instruction::I32Const(0));
    } else if let Some(rl) = flat_ret_loc {
      let scratch = b.i32();
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(res_layout.alignment),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(scratch),
      ]);
      self.emit_store_flat_to_mem(&mut b, res_cabi, &[rl], &flat_results, scratch, 0);
      let lifted = self.emit_lift_cabi_from_mem(owner, &mut b, env, res_cabi, res_ty.as_ref(), scratch, 0, true)?;
      b.extend([
        Instruction::LocalGet(scratch),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(free_idx),
        Instruction::LocalGet(lifted),
      ]);
    } else {
      let rp = retptr_opt.expect("retptr");
      let lifted = self.emit_lift_cabi_from_mem(owner, &mut b, env, res_cabi, res_ty.as_ref(), rp, 0, true)?;
      b.extend([
        Instruction::LocalGet(rp),
        Instruction::I32Const(res_layout.size),
        Instruction::Call(free_idx),
        Instruction::LocalGet(lifted),
      ]);
    }

    Ok(b.finish())
  }
}

// ---------------------------------------------------------------------------
// Expression-Level Dispatch Hooks Called from `perceus_codegen.rs`
// ---------------------------------------------------------------------------

pub(crate) fn emit_component_raise_spread_stderr(
  ctx: &mut PerceusWasmCtx<'_>,
  fixed_args: &[PerceusExpr],
  tail_list: &PerceusExpr,
) -> Result<(), PerceusCodegenError> {
  let mut evaluated = Vec::with_capacity(fixed_args.len());
  for arg in fixed_args {
    let eff = ctx.effective_type(arg);
    let v_ty = wasm_val_type(eff.as_ref());
    let is_heap = effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
    ctx.emit_expr(arg)?;
    let tmp = ctx.alloc_local(v_ty);
    ctx.emit(Instruction::LocalSet(tmp));
    evaluated.push((tmp, eff, is_heap));
  }
  let list_eff = ctx.effective_type(tail_list);
  let elem_ty = extract_list_elem_type(list_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
  let elem_vt = wasm_val_type(elem_ty.as_ref());
  ctx.emit_expr(tail_list)?;
  let list_ptr = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::LocalSet(list_ptr));

  if let Some(write_fn) = ctx.component.fn_cli_write_stderr {
    let (prefix_addr, prefix_len) = ctx.registry.lookup_string(b"Calcit raise");
    ctx.emit(Instruction::I32Const(prefix_addr));
    ctx.emit(Instruction::I32Const(prefix_len));
    ctx.emit_raw(Instruction::Call(write_fn));
    let (sp_addr, sp_len) = ctx.registry.lookup_string(b" ");
    let (val_addr, val_len) = ctx.registry.lookup_string(b"<value>");
    for (tmp, eff, is_heap) in evaluated {
      ctx.emit(Instruction::I32Const(sp_addr));
      ctx.emit(Instruction::I32Const(sp_len));
      ctx.emit_raw(Instruction::Call(write_fn));
      let mut norm = unwrap_schema_alias(eff.as_ref()).unwrap_or_else(|| eff.clone());
      if let CalcitTypeAnnotation::TypeSlot(slot) = norm.as_ref()
        && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
      {
        norm = unwrap_schema_alias(resolved.as_ref()).unwrap_or(resolved);
      }
      let is_scalar = matches!(
        norm.as_ref(),
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
          | CalcitTypeAnnotation::Tag
          | CalcitTypeAnnotation::Nil
          | CalcitTypeAnnotation::Unit
      );
      if is_scalar {
        let str_local = ctx.emit_local_to_str(tmp, norm.as_ref(), true, true)?;
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::I32Const(12));
        ctx.emit(Instruction::I32Add);
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::I32Load(mem_i32(8)));
        ctx.emit_raw(Instruction::Call(write_fn));
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::Call(FN_RC_DROP));
      } else {
        ctx.emit(Instruction::I32Const(val_addr));
        ctx.emit(Instruction::I32Const(val_len));
        ctx.emit_raw(Instruction::Call(write_fn));
        if is_heap {
          ctx.emit(Instruction::LocalGet(tmp));
          ctx.emit(Instruction::Call(FN_RC_DROP));
        }
      }
    }
    let len_loc = ctx.alloc_local(ValType::I32);
    let idx_loc = ctx.alloc_local(ValType::I32);
    let elem_loc = ctx.alloc_local(elem_vt);
    ctx.emit(Instruction::LocalGet(list_ptr));
    ctx.emit(Instruction::I32Load(mem_i32(8)));
    ctx.emit(Instruction::LocalSet(len_loc));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(idx_loc));
    ctx.emit(Instruction::Block(BlockType::Empty));
    ctx.block_depth += 1;
    ctx.emit(Instruction::Loop(BlockType::Empty));
    ctx.block_depth += 1;
    ctx.emit(Instruction::LocalGet(idx_loc));
    ctx.emit(Instruction::LocalGet(len_loc));
    ctx.emit(Instruction::I32GeU);
    ctx.emit(Instruction::BrIf(1));
    ctx.emit(Instruction::I32Const(sp_addr));
    ctx.emit(Instruction::I32Const(sp_len));
    ctx.emit_raw(Instruction::Call(write_fn));
    ctx.emit(Instruction::LocalGet(list_ptr));
    ctx.emit(Instruction::LocalGet(idx_loc));
    ctx.emit(Instruction::I32Const(3));
    ctx.emit(Instruction::I32Shl);
    ctx.emit(Instruction::I32Add);
    match elem_vt {
      ValType::F64 => ctx.emit(Instruction::F64Load(mem_f64(16))),
      _ => ctx.emit(Instruction::I32Load(mem_i32(16))),
    }
    ctx.emit(Instruction::LocalSet(elem_loc));
    let mut norm = unwrap_schema_alias(elem_ty.as_ref()).unwrap_or_else(|| elem_ty.clone());
    if let CalcitTypeAnnotation::TypeSlot(slot) = norm.as_ref()
      && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
    {
      norm = unwrap_schema_alias(resolved.as_ref()).unwrap_or(resolved);
    }
    let is_scalar = matches!(
      norm.as_ref(),
      CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Number
        | CalcitTypeAnnotation::Numeric(_)
        | CalcitTypeAnnotation::Bool
        | CalcitTypeAnnotation::Tag
        | CalcitTypeAnnotation::Nil
        | CalcitTypeAnnotation::Unit
    );
    if is_scalar {
      let elem_is_str = matches!(norm.as_ref(), CalcitTypeAnnotation::String);
      if elem_is_str {
        ctx.emit(Instruction::LocalGet(elem_loc));
        ctx.emit(Instruction::Call(FN_RC_DUP));
      }
      let str_local = ctx.emit_local_to_str(elem_loc, norm.as_ref(), true, true)?;
      ctx.emit(Instruction::LocalGet(str_local));
      ctx.emit(Instruction::I32Const(12));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalGet(str_local));
      ctx.emit(Instruction::I32Load(mem_i32(8)));
      ctx.emit_raw(Instruction::Call(write_fn));
      ctx.emit(Instruction::LocalGet(str_local));
      ctx.emit(Instruction::Call(FN_RC_DROP));
    } else {
      ctx.emit(Instruction::I32Const(val_addr));
      ctx.emit(Instruction::I32Const(val_len));
      ctx.emit_raw(Instruction::Call(write_fn));
    }
    ctx.emit(Instruction::LocalGet(idx_loc));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(idx_loc));
    ctx.emit(Instruction::Br(0));
    ctx.emit(Instruction::End);
    ctx.block_depth -= 1;
    ctx.emit(Instruction::End);
    ctx.block_depth -= 1;
    let (nl_addr, nl_len) = ctx.registry.lookup_string(b"\n");
    ctx.emit(Instruction::I32Const(nl_addr));
    ctx.emit(Instruction::I32Const(nl_len));
    ctx.emit_raw(Instruction::Call(write_fn));
  } else {
    for (tmp, _, is_heap) in evaluated {
      if is_heap {
        ctx.emit(Instruction::LocalGet(tmp));
        ctx.emit(Instruction::Call(FN_RC_DROP));
      }
    }
  }
  ctx.emit(Instruction::LocalGet(list_ptr));
  ctx.emit(Instruction::Call(FN_RC_DROP));
  ctx.emit(Instruction::Unreachable);
  Ok(())
}

pub(crate) fn emit_component_raise_stderr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  let mut evaluated = Vec::with_capacity(args.len());
  for arg in args {
    let eff = ctx.effective_type(arg);
    let v_ty = wasm_val_type(eff.as_ref());
    let is_heap = effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
    ctx.emit_expr(arg)?;
    let tmp = ctx.alloc_local(v_ty);
    ctx.emit(Instruction::LocalSet(tmp));
    evaluated.push((tmp, eff, is_heap));
  }
  if let Some(write_fn) = ctx.component.fn_cli_write_stderr {
    let (prefix_addr, prefix_len) = ctx.registry.lookup_string(b"Calcit raise");
    ctx.emit(Instruction::I32Const(prefix_addr));
    ctx.emit(Instruction::I32Const(prefix_len));
    ctx.emit_raw(Instruction::Call(write_fn));
    let (sp_addr, sp_len) = ctx.registry.lookup_string(b" ");
    let (val_addr, val_len) = ctx.registry.lookup_string(b"<value>");
    for (tmp, eff, is_heap) in evaluated {
      ctx.emit(Instruction::I32Const(sp_addr));
      ctx.emit(Instruction::I32Const(sp_len));
      ctx.emit_raw(Instruction::Call(write_fn));
      let mut norm = unwrap_schema_alias(eff.as_ref()).unwrap_or_else(|| eff.clone());
      if let CalcitTypeAnnotation::TypeSlot(slot) = norm.as_ref()
        && let Some(resolved) = calcit_core::calcit::resolve_type_slot(slot.as_ref())
      {
        norm = unwrap_schema_alias(resolved.as_ref()).unwrap_or(resolved);
      }
      let is_scalar = matches!(
        norm.as_ref(),
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
          | CalcitTypeAnnotation::Tag
          | CalcitTypeAnnotation::Nil
          | CalcitTypeAnnotation::Unit
      );
      if is_scalar {
        let str_local = ctx.emit_local_to_str(tmp, norm.as_ref(), true, true)?;
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::I32Const(12));
        ctx.emit(Instruction::I32Add);
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::I32Load(mem_i32(8)));
        ctx.emit_raw(Instruction::Call(write_fn));
        ctx.emit(Instruction::LocalGet(str_local));
        ctx.emit(Instruction::Call(FN_RC_DROP));
      } else {
        ctx.emit(Instruction::I32Const(val_addr));
        ctx.emit(Instruction::I32Const(val_len));
        ctx.emit_raw(Instruction::Call(write_fn));
        if is_heap {
          ctx.emit(Instruction::LocalGet(tmp));
          ctx.emit(Instruction::Call(FN_RC_DROP));
        }
      }
    }
    let (nl_addr, nl_len) = ctx.registry.lookup_string(b"\n");
    ctx.emit(Instruction::I32Const(nl_addr));
    ctx.emit(Instruction::I32Const(nl_len));
    ctx.emit_raw(Instruction::Call(write_fn));
  } else {
    for (tmp, _, is_heap) in evaluated {
      if is_heap {
        ctx.emit(Instruction::LocalGet(tmp));
        ctx.emit(Instruction::Call(FN_RC_DROP));
      }
    }
  }
  ctx.emit(Instruction::Unreachable);
  Ok(())
}

pub(crate) fn emit_component_stdio_line(
  ctx: &mut PerceusWasmCtx<'_>,
  name: &str,
  args: &[PerceusExpr],
) -> Result<(), PerceusCodegenError> {
  let write_fn = if name == "eprintln" {
    ctx.component.fn_cli_write_stderr.expect("write_stderr")
  } else {
    ctx.component.fn_cli_write_stdout.expect("write_stdout")
  };

  let mut evaluated = Vec::with_capacity(args.len());
  for arg in args {
    let eff = ctx.effective_type(arg);
    let v_ty = wasm_val_type(eff.as_ref());
    ctx.emit_expr(arg)?;
    let tmp = ctx.alloc_local(v_ty);
    ctx.emit(Instruction::LocalSet(tmp));
    evaluated.push((tmp, eff));
  }
  let (sp_addr, sp_len) = ctx.registry.lookup_string(b" ");
  for (idx, (tmp, eff)) in evaluated.into_iter().enumerate() {
    if idx > 0 {
      ctx.emit(Instruction::I32Const(sp_addr));
      ctx.emit(Instruction::I32Const(sp_len));
      ctx.emit_raw(Instruction::Call(write_fn));
    }
    let str_local = ctx.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
    ctx.emit(Instruction::LocalGet(str_local));
    ctx.emit(Instruction::I32Const(12));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(str_local));
    ctx.emit(Instruction::I32Load(mem_i32(8)));
    ctx.emit_raw(Instruction::Call(write_fn));
    ctx.emit(Instruction::LocalGet(str_local));
    ctx.emit(Instruction::Call(FN_RC_DROP));
  }
  let (nl_addr, nl_len) = ctx.registry.lookup_string(b"\n");
  ctx.emit(Instruction::I32Const(nl_addr));
  ctx.emit(Instruction::I32Const(nl_len));
  ctx.emit_raw(Instruction::Call(write_fn));
  ctx.emit(Instruction::I32Const(0));
  Ok(())
}

fn emit_quit_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("quit!", args, 1)?;
  ctx.emit_expr(&args[0])?;
  let code_f64 = ctx.alloc_local(ValType::F64);
  ctx.emit(Instruction::LocalTee(code_f64));
  ctx.emit(Instruction::LocalGet(code_f64));
  ctx.emit(Instruction::F64Floor);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(code_f64));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(code_f64));
  ctx.emit(Instruction::F64Const(Ieee64::from(255.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(code_f64));
  ctx.emit(Instruction::I32TruncF64U);
  if ctx.boundary == WasmBoundary::Component {
    let exit_idx = ctx.component.imp("wasi:cli/exit@0.3.1", "exit-with-code");
    ctx.emit_raw(Instruction::Call(exit_idx));
  } else {
    // Preview 1 `wasi_snapshot_preview1::proc_exit` is imported at slot 1 (after `fd_write` at 0).
    ctx.emit_raw(Instruction::Call(1));
  }
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::I32Const(0));
  Ok(())
}

fn emit_fs_path_construct(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("fs:path", args, 1)?;
  let layout = ctx
    .component
    .fs_path_layout
    .as_ref()
    .or_else(|| {
      let tref = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/FsPath"), Arc::new(Vec::new()));
      ctx.registry.lookup_struct_spec(None, &tref, None)
    })
    .ok_or_else(|| PerceusCodegenError::new(ctx.owner, "missing `calcit.core/FsPath` StructLayout"))?;
  let hdr = layout.kind_and_size;
  ctx.emit_expr(&args[0])?;
  let val_loc = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::LocalSet(val_loc));
  let out = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::I32Const(layout.total_bytes));
  ctx.emit(Instruction::Call(FN_ALLOC));
  ctx.emit(Instruction::LocalTee(out));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Store(mem_i32(0)));
  ctx.emit(Instruction::LocalGet(out));
  ctx.emit(Instruction::I32Const(hdr));
  ctx.emit(Instruction::I32Store(mem_i32(4)));
  ctx.emit(Instruction::LocalGet(out));
  ctx.emit(Instruction::LocalGet(val_loc));
  ctx.emit(Instruction::I32Store(mem_i32(8)));
  ctx.emit(Instruction::LocalGet(out));
  Ok(())
}

fn emit_fs_path_to_string(ctx: &mut PerceusWasmCtx<'_>, path_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
  ctx.emit_expr(path_expr)?;
  let fsp = ctx.alloc_local(ValType::I32);
  let val_str = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::LocalTee(fsp));
  ctx.emit(Instruction::I32Load(mem_i32(8)));
  ctx.emit(Instruction::LocalTee(val_str));
  ctx.emit(Instruction::Call(FN_RC_DUP));
  ctx.emit(Instruction::LocalGet(fsp));
  ctx.emit(Instruction::Call(FN_RC_DROP));
  ctx.emit(Instruction::LocalGet(val_str));
  Ok(())
}

pub(crate) fn try_emit_wasi_proc(
  ctx: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  proc_op: CalcitProc,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  match proc_op {
    CalcitProc::GetArgs => {
      ctx.expect_arity("&get-args", args, 0)?;
      let fn_idx = ctx.component.fn_cli_get_args.expect("fn_cli_get_args");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    CalcitProc::GetEnv => {
      ctx.expect_arity("&get-env", args, 1)?;
      ctx.emit_expr(&args[0])?;
      let fn_idx = ctx.component.fn_cli_get_env.expect("fn_cli_get_env");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    CalcitProc::Quit => {
      emit_quit_expr(ctx, args)?;
      Ok(true)
    }
    CalcitProc::NativeReadStdinText => {
      for a in args {
        let eff = ctx.effective_type(a);
        let is_heap = effective_ownership(a.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
        ctx.emit_expr(a)?;
        if is_heap {
          ctx.emit(Instruction::Call(FN_RC_DROP));
        } else {
          ctx.emit(Instruction::Drop);
        }
      }
      let fn_idx = ctx.component.fn_cli_read_stdin.expect("fn_cli_read_stdin");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    CalcitProc::MonotonicTimeMs => {
      ctx.expect_arity("monotonic-time-ms", args, 0)?;
      emit_wasi_clock_ms_expr(ctx, 1)?;
      Ok(true)
    }
    CalcitProc::UnixTimeMs => {
      ctx.expect_arity("unix-time-ms", args, 0)?;
      emit_wasi_clock_ms_expr(ctx, 0)?;
      Ok(true)
    }
    CalcitProc::NativeSecureRandomBytes => {
      emit_wasi_secure_random_bytes_expr(ctx, args)?;
      Ok(true)
    }
    CalcitProc::NativeWaitMs => {
      emit_wasi_wait_proc_expr(ctx, args)?;
      Ok(true)
    }
    CalcitProc::NativeFsReadDir => {
      emit_wasi_fs_read_dir_proc_expr(ctx, args)?;
      Ok(true)
    }
    _ => Ok(false),
  }
}

pub(crate) fn try_emit_wasi_method(
  ctx: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  receiver: &PerceusExpr,
  recv_ty: &CalcitTypeAnnotation,
  method: &str,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  if !is_fs_path_type(recv_ty) {
    return Ok(false);
  }
  match method {
    "read-text" => {
      ctx.expect_arity(".read-text", args, 0)?;
      ctx.emit_expr(receiver)?;
      let fn_idx = ctx.component.fn_fs_read_text.expect("fn_fs_read_text");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    "read-bytes" => {
      ctx.expect_arity(".read-bytes", args, 0)?;
      ctx.emit_expr(receiver)?;
      let fn_idx = ctx.component.fn_fs_read_bytes.expect("fn_fs_read_bytes");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    "write-text!" | "write-bytes!" => {
      ctx.expect_arity(method, args, 1)?;
      ctx.emit_expr(receiver)?;
      let r_loc = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalSet(r_loc));
      ctx.emit_expr(&args[0])?;
      let a_loc = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalSet(a_loc));
      ctx.emit(Instruction::LocalGet(r_loc));
      ctx.emit(Instruction::LocalGet(a_loc));
      let fn_idx = ctx.component.fn_fs_write_bytes.expect("fn_fs_write_bytes");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    "read-dir" => {
      ctx.expect_arity(".read-dir", args, 0)?;
      emit_wasi_fs_path_read_dir_expr(ctx, receiver, false)?;
      Ok(true)
    }
    "walk-dir" => {
      ctx.expect_arity(".walk-dir", args, 0)?;
      emit_wasi_fs_path_read_dir_expr(ctx, receiver, true)?;
      Ok(true)
    }
    "to-string" => {
      ctx.expect_arity(".to-string", args, 0)?;
      emit_fs_path_to_string(ctx, receiver)?;
      Ok(true)
    }
    _ => Ok(false),
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WasiCoreIntrinsic {
  GetArgs,
  GetEnv,
  Quit,
  ReadStdinText,
  FsPath,
  FsPathReadText,
  FsPathReadBytes,
  FsPathWrite,
  FsPathReadDir { recursive: bool },
  TryReadDir,
  FsReadDirProc,
  FsPathToString,
  WaitMs,
  WaitMsProc,
  ClockMs { kind: i32 },
  ConsumeReadableByteStream,
  SecureRandomBytes,
  SecureRandomBytesProc,
}

impl WasiCoreIntrinsic {
  fn from_name(name: &str) -> Option<Self> {
    match name {
      "get-args" | "&get-args" => Some(Self::GetArgs),
      "get-env" | "&get-env" => Some(Self::GetEnv),
      "quit!" => Some(Self::Quit),
      "read-stdin-text" | "&read-stdin-text" => Some(Self::ReadStdinText),
      "fs:path" => Some(Self::FsPath),
      "fs-path:read-text" => Some(Self::FsPathReadText),
      "fs-path:read-bytes" => Some(Self::FsPathReadBytes),
      "fs-path:write-text" | "fs-path:write-text!" | "fs-path:write-bytes" | "fs-path:write-bytes!" => Some(Self::FsPathWrite),
      "fs-path:read-dir" => Some(Self::FsPathReadDir { recursive: false }),
      "fs-path:walk-dir" => Some(Self::FsPathReadDir { recursive: true }),
      "try-read-dir" => Some(Self::TryReadDir),
      "&fs-read-dir" => Some(Self::FsReadDirProc),
      "fs-path:to-string" => Some(Self::FsPathToString),
      "wait-ms" => Some(Self::WaitMs),
      "&wait-ms" => Some(Self::WaitMsProc),
      "monotonic-time-ms" => Some(Self::ClockMs { kind: 1 }),
      "unix-time-ms" => Some(Self::ClockMs { kind: 0 }),
      "consume-readable-byte-stream" => Some(Self::ConsumeReadableByteStream),
      "secure-random-bytes" => Some(Self::SecureRandomBytes),
      "&secure-random-bytes" => Some(Self::SecureRandomBytesProc),
      _ => None,
    }
  }
}

pub(crate) fn is_wasi_core_intrinsic(name: &str) -> bool {
  WasiCoreIntrinsic::from_name(name).is_some()
}

pub(crate) fn try_emit_wasi_core_call(
  ctx: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  name: &str,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  let Some(intrinsic) = WasiCoreIntrinsic::from_name(name) else {
    return Ok(false);
  };
  match intrinsic {
    WasiCoreIntrinsic::GetArgs => {
      ctx.expect_arity(name, args, 0)?;
      let fn_idx = ctx.component.fn_cli_get_args.expect("fn_cli_get_args");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::GetEnv => {
      ctx.expect_arity(name, args, 1)?;
      ctx.emit_expr(&args[0])?;
      let fn_idx = ctx.component.fn_cli_get_env.expect("fn_cli_get_env");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::Quit => {
      emit_quit_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::ReadStdinText => {
      ctx.expect_arity(name, args, 0)?;
      let fn_idx = ctx.component.fn_cli_read_stdin.expect("fn_cli_read_stdin");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::FsPath => {
      emit_fs_path_construct(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathReadText => {
      ctx.expect_arity(name, args, 1)?;
      ctx.emit_expr(&args[0])?;
      let fn_idx = ctx.component.fn_fs_read_text.expect("fn_fs_read_text");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathReadBytes => {
      ctx.expect_arity(name, args, 1)?;
      ctx.emit_expr(&args[0])?;
      let fn_idx = ctx.component.fn_fs_read_bytes.expect("fn_fs_read_bytes");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathWrite => {
      ctx.expect_arity(name, args, 2)?;
      ctx.emit_expr(&args[0])?;
      let r_loc = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalSet(r_loc));
      ctx.emit_expr(&args[1])?;
      let a_loc = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalSet(a_loc));
      ctx.emit(Instruction::LocalGet(r_loc));
      ctx.emit(Instruction::LocalGet(a_loc));
      let fn_idx = ctx.component.fn_fs_write_bytes.expect("fn_fs_write_bytes");
      ctx.emit_raw(Instruction::Call(fn_idx));
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathReadDir { recursive } => {
      ctx.expect_arity(name, args, 1)?;
      emit_wasi_fs_path_read_dir_expr(ctx, &args[0], recursive)?;
      Ok(true)
    }
    WasiCoreIntrinsic::TryReadDir => {
      emit_wasi_try_read_dir_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::FsReadDirProc => {
      emit_wasi_fs_read_dir_proc_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::FsPathToString => {
      ctx.expect_arity(name, args, 1)?;
      emit_fs_path_to_string(ctx, &args[0])?;
      Ok(true)
    }
    WasiCoreIntrinsic::WaitMs => {
      emit_wasi_public_wait_ms_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::WaitMsProc => {
      emit_wasi_wait_proc_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::ClockMs { kind } => {
      ctx.expect_arity(name, args, 0)?;
      emit_wasi_clock_ms_expr(ctx, kind)?;
      Ok(true)
    }
    WasiCoreIntrinsic::ConsumeReadableByteStream => {
      emit_wasi_http_consume_stream_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::SecureRandomBytes => {
      emit_wasi_public_secure_random_bytes_expr(ctx, args)?;
      Ok(true)
    }
    WasiCoreIntrinsic::SecureRandomBytesProc => {
      emit_wasi_secure_random_bytes_expr(ctx, args)?;
      Ok(true)
    }
  }
}

fn emit_drop_ignored_expr(ctx: &mut PerceusWasmCtx<'_>, expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
  let eff = ctx.effective_type(expr);
  let is_heap = effective_ownership(expr.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
  ctx.emit_expr(expr)?;
  if is_heap {
    ctx.emit(Instruction::Call(FN_RC_DROP));
  } else {
    ctx.emit(Instruction::Drop);
  }
  Ok(())
}

fn emit_wasi_fs_path_read_dir_expr(
  ctx: &mut PerceusWasmCtx<'_>,
  fspath_expr: &PerceusExpr,
  recursive: bool,
) -> Result<(), PerceusCodegenError> {
  let path_str = ctx.alloc_local(ValType::I32);
  emit_fs_path_to_string(ctx, fspath_expr)?;
  ctx.emit(Instruction::LocalSet(path_str));
  let msg: &[u8] = if recursive {
    b"fs-path:walk-dir failed"
  } else {
    b"fs-path:read-dir failed"
  };
  let (ra, rl) = ctx.registry.lookup_string(msg);
  let err_str = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::I32Const(ra));
  ctx.emit(Instruction::I32Const(rl));
  ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
  ctx.emit(Instruction::LocalSet(err_str));
  let fn_idx = ctx.component.fn_fs_read_dir.expect("fn_fs_read_dir");
  ctx.emit(Instruction::LocalGet(path_str));
  ctx.emit(Instruction::LocalGet(err_str));
  ctx.emit(Instruction::I32Const(i32::from(recursive)));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit_raw(Instruction::Call(fn_idx));
  Ok(())
}

fn emit_wasi_try_read_dir_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  if args.is_empty() || args.len() > 2 {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      format!("try-read-dir expects 1 or 2 arguments, got {}", args.len()),
    ));
  }
  let path_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::LocalSet(path_loc));

  let rec_loc = ctx.alloc_local(ValType::I32);
  if args.len() == 2 {
    let opt_layout = ctx.component.opt_bool_layout.as_ref().expect("Option<Bool> layout").clone();
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1) as i32;
    let opt_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit_expr(&args[1])?;
    ctx.emit(Instruction::LocalTee(opt_ptr));
    ctx.emit(Instruction::I32Load(mem_i32(8)));
    ctx.emit(Instruction::I32Const(some_idx));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
    ctx.emit(Instruction::LocalGet(opt_ptr));
    ctx.emit(Instruction::I32Load(mem_i32(EnumLayout::payload_offset(0))));
    ctx.emit(Instruction::Else);
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalSet(rec_loc));
    ctx.emit(Instruction::LocalGet(opt_ptr));
    ctx.emit(Instruction::Call(FN_RC_DROP));
  } else {
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(rec_loc));
  }

  let (ra, rl) = ctx.registry.lookup_string(b"try-read-dir failed");
  let err_loc = ctx.alloc_local(ValType::I32);
  ctx.emit(Instruction::I32Const(ra));
  ctx.emit(Instruction::I32Const(rl));
  ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
  ctx.emit(Instruction::LocalSet(err_loc));

  let fn_idx = ctx.component.fn_fs_read_dir.expect("fn_fs_read_dir");
  ctx.emit(Instruction::LocalGet(path_loc));
  ctx.emit(Instruction::LocalGet(err_loc));
  ctx.emit(Instruction::LocalGet(rec_loc));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit_raw(Instruction::Call(fn_idx));
  Ok(())
}

fn emit_wasi_fs_read_dir_proc_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  if args.len() != 4 && args.len() != 5 {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      format!("&fs-read-dir expects 4 or 5 arguments, got {}", args.len()),
    ));
  }
  let is_core_result_proto = |ty: &CalcitTypeAnnotation| -> bool {
    match ty {
      CalcitTypeAnnotation::EnumDef(def) | CalcitTypeAnnotation::EnumValue(def) | CalcitTypeAnnotation::Enum(def, _) => {
        def.definition_ref().is_some_and(|r| r.as_ref() == "calcit.core/Result") || def.name().ref_str() == "Result"
      }
      CalcitTypeAnnotation::TypeRef(name, _) => matches!(name.as_ref(), "calcit.core/Result" | "Result"),
      _ => false,
    }
  };
  let is_core_fspath_proto = |ty: &CalcitTypeAnnotation| -> bool {
    match ty {
      CalcitTypeAnnotation::StructDef(def) | CalcitTypeAnnotation::StructValue(def) | CalcitTypeAnnotation::Struct(def, _) => {
        def.definition_ref.as_deref() == Some("calcit.core/FsPath") || def.name.ref_str() == "FsPath"
      }
      CalcitTypeAnnotation::TypeRef(name, _) => matches!(name.as_ref(), "calcit.core/FsPath" | "FsPath"),
      _ => false,
    }
  };
  let result_proto_ty = ctx.effective_type(&args[0]);
  let path_proto_ty = ctx.effective_type(&args[1]);
  if !is_core_result_proto(result_proto_ty.as_ref()) || !is_core_fspath_proto(path_proto_ty.as_ref()) {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      "E_WASI_COMMAND_CAPABILITY: `&fs-read-dir` on Perceus WASI requires core `calcit.core/Result` and `calcit.core/FsPath` prototypes",
    ));
  }
  // Evaluate Result and FsPath prototype expressions in strict source order before I/O.
  emit_drop_ignored_expr(ctx, &args[0])?;
  emit_drop_ignored_expr(ctx, &args[1])?;
  let path_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[2])?;
  ctx.emit(Instruction::LocalSet(path_loc));
  let err_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[3])?;
  ctx.emit(Instruction::LocalSet(err_loc));
  let rec_loc = ctx.alloc_local(ValType::I32);
  if args.len() == 5 {
    ctx.emit_expr(&args[4])?;
    ctx.emit(Instruction::LocalSet(rec_loc));
  } else {
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(rec_loc));
  }
  let fn_idx = ctx.component.fn_fs_read_dir.expect("fn_fs_read_dir");
  ctx.emit(Instruction::LocalGet(path_loc));
  ctx.emit(Instruction::LocalGet(err_loc));
  ctx.emit(Instruction::LocalGet(rec_loc));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit_raw(Instruction::Call(fn_idx));
  Ok(())
}

fn emit_wasi_public_wait_ms_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("wait-ms", args, 1)?;
  let ms_loc = ctx.alloc_local(ValType::F64);
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::LocalSet(ms_loc));

  let res_layout = ctx
    .component
    .res_unit_string_layout
    .as_ref()
    .expect("Result<Unit, String> layout")
    .clone();
  let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(4_294_967_295.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    let (ra, rl) = ctx
      .registry
      .lookup_string(b"wait-ms expected an integer millisecond duration in 0..4294967295");
    let err_str = ctx.alloc_local(ValType::I32);
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(ra));
    ctx.emit(Instruction::I32Const(rl));
    ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
    ctx.emit(Instruction::LocalSet(err_str));
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Store(mem_i32(0)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(err_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::LocalGet(err_str));
    ctx.emit(Instruction::I32Store(mem_i32(16)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    let (ha, hl) = ctx.registry.lookup_string(b"wait-ms failed");
    let err_loc = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(ha));
    ctx.emit(Instruction::I32Const(hl));
    ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
    ctx.emit(Instruction::LocalSet(err_loc));
    emit_wasi_wait_from_locals(ctx, ms_loc, err_loc)?;
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_wasi_wait_proc_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("&wait-ms", args, 3)?;
  emit_drop_ignored_expr(ctx, &args[0])?;
  let ms_loc = ctx.alloc_local(ValType::F64);
  ctx.emit_expr(&args[1])?;
  ctx.emit(Instruction::LocalSet(ms_loc));
  let err_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[2])?;
  ctx.emit(Instruction::LocalSet(err_loc));
  emit_wasi_wait_from_locals(ctx, ms_loc, err_loc)
}

fn emit_wasi_wait_from_locals(ctx: &mut PerceusWasmCtx<'_>, ms_loc: u32, err_loc: u32) -> Result<(), PerceusCodegenError> {
  if ctx.boundary == WasmBoundary::Component {
    let fn_idx = ctx.component.fn_wasi_wait.expect("fn_wasi_wait");
    ctx.emit(Instruction::LocalGet(ms_loc));
    ctx.emit(Instruction::LocalGet(err_loc));
    ctx.emit_raw(Instruction::Call(fn_idx));
    return Ok(());
  }

  let poll_idx = ctx.component.preview1_poll_idx.expect("preview1 poll_oneoff import");
  let res_layout = ctx
    .component
    .res_unit_string_layout
    .as_ref()
    .expect("Result<Unit, String> layout")
    .clone();
  let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(ms_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(4_294_967_295.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Store(mem_i32(0)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(err_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::LocalGet(err_loc));
    ctx.emit(Instruction::I32Store(mem_i32(16)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    ctx.emit(Instruction::LocalGet(ms_loc));
    ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
    ctx.emit(Instruction::F64Eq);
    ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
    {
      let res_ptr = ctx.alloc_local(ValType::I32);
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::Call(FN_RC_DROP));
      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(ok_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::Else);
    {
      // Allocate 96-byte temporary block (8-byte Perceus header + 88-byte subscription/event/nevents).
      let hdr = ctx.alloc_local(ValType::I32);
      let sub = ctx.alloc_local(ValType::I32);
      let ev = ctx.alloc_local(ValType::I32);
      let nev = ctx.alloc_local(ValType::I32);
      let ok_flag = ctx.alloc_local(ValType::I32);
      let res_ptr = ctx.alloc_local(ValType::I32);

      ctx.emit(Instruction::I32Const(96));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(hdr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(hdr));
      ctx.emit(Instruction::I32Const(96 << 16));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(hdr));
      ctx.emit(Instruction::I32Const(8));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalTee(sub));
      ctx.emit(Instruction::I32Const(48));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalSet(ev));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I32Const(80));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalSet(nev));

      // __wasi_subscription_t (48 bytes): userdata@0, tag=0(CLOCK)@8, clock_id=1(MONOTONIC)@16, timeout@24, precision@32, flags=0@40.
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I64Const(0x4341_4c43_4954_5741));
      ctx.emit(Instruction::I64Store(mem_i64(0)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store8(mem_u8(8)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::LocalGet(ms_loc));
      ctx.emit(Instruction::I64TruncF64U);
      ctx.emit(Instruction::I64Const(1_000_000));
      ctx.emit(Instruction::I64Mul);
      ctx.emit(Instruction::I64Store(mem_i64(24)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I64Const(1_000_000));
      ctx.emit(Instruction::I64Store(mem_i64(32)));
      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store16(mem_i16(40)));

      ctx.emit(Instruction::LocalGet(sub));
      ctx.emit(Instruction::LocalGet(ev));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::LocalGet(nev));
      ctx.emit_raw(Instruction::Call(poll_idx));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::LocalGet(nev));
      ctx.emit(Instruction::I32Load(mem_i32(0)));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalGet(ev));
      ctx.emit(Instruction::I64Load(mem_i64(0)));
      ctx.emit(Instruction::I64Const(0x4341_4c43_4954_5741));
      ctx.emit(Instruction::I64Eq);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalGet(ev));
      ctx.emit(Instruction::I32Load16U(mem_i16(8)));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalGet(ev));
      ctx.emit(Instruction::I32Load8U(mem_u8(10)));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalSet(ok_flag));

      ctx.emit(Instruction::LocalGet(hdr));
      ctx.emit(Instruction::Call(FN_FREE));

      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(ok_flag));
      ctx.emit(Instruction::If(BlockType::Empty));
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::Call(FN_RC_DROP));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(ok_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(err_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn require_wasi_clock_or_random_capability(owner: &str, op: &str, options: &PerceusWasmOptions) -> Result<(), PerceusCodegenError> {
  if !options.wasi {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASM_CAPABILITY: `{op}` requires `calcit wasi --perceus` and is unavailable on freestanding `calcit wasm`"),
    ));
  }
  if options.world == WasiWorld::Realtime {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME_CAPABILITY: `{op}` is not supported in `--world realtime` (`{}`)",
        crate::realtime_server::MODULE
      ),
    ));
  }
  if options.world == WasiWorld::Http && options.boundary != WasmBoundary::Component {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_WASI_HTTP_CAPABILITY: `{op}` in `--world http` requires `--boundary component`"),
    ));
  }
  Ok(())
}

const PERCEUS_WASI_CLOCK_SCRATCH: i32 = 32;

fn emit_wasi_clock_ms_expr(ctx: &mut PerceusWasmCtx<'_>, clock_id: i32) -> Result<(), PerceusCodegenError> {
  if ctx.boundary == WasmBoundary::Component {
    if ctx.component.world == WasiWorld::Http {
      if clock_id == 1 {
        let now_idx = ctx.component.imp("wasi:clocks/monotonic-clock@0.2.12", "now");
        ctx.emit_raw(Instruction::Call(now_idx));
        ctx.emit(Instruction::F64ConvertI64U);
        ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
        ctx.emit(Instruction::F64Div);
        return Ok(());
      }
      let now_idx = ctx.component.imp("wasi:clocks/wall-clock@0.2.12", "now");
      ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
      ctx.emit_raw(Instruction::Call(now_idx));
      ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
      ctx.emit(Instruction::I64Load(mem_f64(0)));
      ctx.emit(Instruction::F64ConvertI64U);
      ctx.emit(Instruction::F64Const(Ieee64::from(1000.0)));
      ctx.emit(Instruction::F64Mul);
      ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
      ctx.emit(Instruction::I32Load(mem_i32(8)));
      ctx.emit(Instruction::F64ConvertI32U);
      ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
      ctx.emit(Instruction::F64Div);
      ctx.emit(Instruction::F64Add);
      return Ok(());
    }
    if clock_id == 1 {
      let now_idx = ctx.component.imp("wasi:clocks/monotonic-clock@0.3.1", "now");
      ctx.emit_raw(Instruction::Call(now_idx));
      ctx.emit(Instruction::F64ConvertI64U);
      ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
      ctx.emit(Instruction::F64Div);
      return Ok(());
    }
    let now_idx = ctx.component.imp("wasi:clocks/system-clock@0.3.1", "now");
    ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
    ctx.emit_raw(Instruction::Call(now_idx));
    ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
    ctx.emit(Instruction::I64Load(mem_f64(0)));
    ctx.emit(Instruction::F64ConvertI64S);
    ctx.emit(Instruction::F64Const(Ieee64::from(1000.0)));
    ctx.emit(Instruction::F64Mul);
    ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
    ctx.emit(Instruction::I32Load(mem_i32(8)));
    ctx.emit(Instruction::F64ConvertI32U);
    ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
    ctx.emit(Instruction::F64Div);
    ctx.emit(Instruction::F64Add);
    return Ok(());
  }

  let clock_idx = ctx.component.preview1_clock_idx.expect("preview1 clock_time_get import");
  ctx.emit(Instruction::I32Const(clock_id));
  ctx.emit(Instruction::I64Const(1_000_000));
  ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
  ctx.emit_raw(Instruction::Call(clock_idx));
  ctx.emit(Instruction::If(BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::I32Const(PERCEUS_WASI_CLOCK_SCRATCH));
  ctx.emit(Instruction::I64Load(mem_f64(0)));
  ctx.emit(Instruction::F64ConvertI64U);
  ctx.emit(Instruction::F64Const(Ieee64::from(1_000_000.0)));
  ctx.emit(Instruction::F64Div);
  Ok(())
}

fn emit_wasi_public_secure_random_bytes_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("secure-random-bytes", args, 1)?;
  let size_loc = ctx.alloc_local(ValType::F64);
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::LocalSet(size_loc));

  let res_layout = ctx
    .component
    .res_buffer_string_layout
    .as_ref()
    .expect("Result<Buffer, String> layout")
    .clone();
  let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(65_536.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    let (ra, rl) = ctx
      .registry
      .lookup_string(b"secure-random-bytes expected an integer byte count in 0..65536");
    let err_str = ctx.alloc_local(ValType::I32);
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(ra));
    ctx.emit(Instruction::I32Const(rl));
    ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
    ctx.emit(Instruction::LocalSet(err_str));
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(err_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::LocalGet(err_str));
    ctx.emit(Instruction::I32Store(mem_i32(16)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    let (ha, hl) = ctx.registry.lookup_string(b"secure-random-bytes failed");
    let err_loc = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(ha));
    ctx.emit(Instruction::I32Const(hl));
    ctx.emit(Instruction::Call(crate::perceus_codegen::FN_STR_FROM_RODATA));
    ctx.emit(Instruction::LocalSet(err_loc));
    emit_wasi_secure_random_bytes_from_locals(ctx, size_loc, err_loc)?;
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_wasi_secure_random_bytes_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  ctx.expect_arity("&secure-random-bytes", args, 3)?;
  // Arg 0 is EnumDef prototype (`UnboxedScalar`, drop).
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::Drop);
  let size_loc = ctx.alloc_local(ValType::F64);
  ctx.emit_expr(&args[1])?;
  ctx.emit(Instruction::LocalSet(size_loc));
  let err_loc = ctx.alloc_local(ValType::I32);
  ctx.emit_expr(&args[2])?;
  ctx.emit(Instruction::LocalSet(err_loc));
  emit_wasi_secure_random_bytes_from_locals(ctx, size_loc, err_loc)
}

fn emit_wasi_secure_random_bytes_from_locals(
  ctx: &mut PerceusWasmCtx<'_>,
  size_loc: u32,
  err_loc: u32,
) -> Result<(), PerceusCodegenError> {
  if ctx.boundary == WasmBoundary::Component {
    let fn_idx = ctx.component.fn_wasi_random_bytes.expect("fn_wasi_random_bytes");
    ctx.emit(Instruction::LocalGet(size_loc));
    ctx.emit(Instruction::LocalGet(err_loc));
    ctx.emit_raw(Instruction::Call(fn_idx));
    return Ok(());
  }

  let rand_idx = ctx.component.preview1_random_idx.expect("preview1 random_get import");
  let res_layout = ctx
    .component
    .res_buffer_string_layout
    .as_ref()
    .expect("Result<Buffer, String> layout")
    .clone();
  let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0)));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(size_loc));
  ctx.emit(Instruction::F64Const(Ieee64::from(65_536.0)));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(err_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::LocalGet(err_loc));
    ctx.emit(Instruction::I32Store(mem_i32(16)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    let size_i32 = ctx.alloc_local(ValType::I32);
    let aligned = ctx.alloc_local(ValType::I32);
    let buf_ptr = ctx.alloc_local(ValType::I32);
    let res_ptr = ctx.alloc_local(ValType::I32);
    ctx.emit(Instruction::LocalGet(size_loc));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalTee(size_i32));
    ctx.emit(Instruction::I32Const(19));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::I32Const(-8));
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::LocalTee(aligned));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(buf_ptr));
    ctx.emit(Instruction::LocalGet(aligned));
    ctx.emit(Instruction::I32Const(crate::perceus_codegen::LARGE_BLOCK_SIZE_TAG));
    ctx.emit(Instruction::LocalGet(aligned));
    ctx.emit(Instruction::I32Const(crate::perceus_codegen::FREE_LIST_MAX_BYTES));
    ctx.emit(Instruction::I32LtU);
    ctx.emit(Instruction::Select);
    ctx.emit(Instruction::I32Const(16));
    ctx.emit(Instruction::I32Shl);
    ctx.emit(Instruction::I32Const(DESC_BUFFER));
    ctx.emit(Instruction::I32Or);
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(buf_ptr));
    ctx.emit(Instruction::LocalGet(size_i32));
    ctx.emit(Instruction::I32Store(mem_i32(8)));

    ctx.emit(Instruction::LocalGet(buf_ptr));
    ctx.emit(Instruction::I32Const(12));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(size_i32));
    ctx.emit_raw(Instruction::Call(rand_idx));
    ctx.emit(Instruction::I32Eqz);
    ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
    {
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::Call(FN_RC_DROP));
      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(ok_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::LocalGet(buf_ptr));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::Else);
    {
      ctx.emit(Instruction::LocalGet(buf_ptr));
      ctx.emit(Instruction::Call(FN_RC_DROP));
      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(err_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::LocalGet(err_loc));
      ctx.emit(Instruction::I32Store(mem_i32(16)));
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn extract_perceus_const_f64(expr: &PerceusExpr) -> Option<f64> {
  match &expr.kind {
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      extract_perceus_const_f64(body)
    }
    PerceusExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Number(n)) => Some(*n),
    PerceusExprKind::CallProc {
      proc: CalcitProc::NativeMinus,
      args,
    } if args.len() == 2 => {
      let lhs = extract_perceus_const_f64(&args[0])?;
      let rhs = extract_perceus_const_f64(&args[1])?;
      Some(lhs - rhs)
    }
    _ => None,
  }
}

fn validate_stream_bound_perceus_literal(owner: &str, expr: &PerceusExpr, path: &str) -> Result<Option<u32>, PerceusCodegenError> {
  let Some(n) = extract_perceus_const_f64(expr) else {
    return Ok(None);
  };
  if !n.is_finite() || n.fract() != 0.0 || n <= 0.0 || n > i32::MAX as f64 {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_LITERAL_BOUND: `{path}` must be a positive integer literal no greater than {}",
        i32::MAX
      ),
    ));
  }
  Ok(Some(n as u32))
}

fn unwrap_perceus_rc_wrappers(mut expr: &PerceusExpr) -> &PerceusExpr {
  while let PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } =
    &expr.kind
  {
    expr = body.as_ref();
  }
  expr
}

fn extract_perceus_stream_consumer(
  owner: &str,
  pf: &PerceusFn,
  is_async: bool,
  base_symbol: &str,
  result_cabi: &CabiType,
  program: &PerceusProgram,
) -> Result<Option<CabiStreamConsumer>, PerceusCodegenError> {
  let stream_params: Vec<usize> = pf
    .params
    .iter()
    .enumerate()
    .filter(|(_, p)| is_nominal_core_type(p.ty.as_ref(), "calcit.core/ReadableByteStream"))
    .map(|(i, _)| i)
    .collect();
  if stream_params.is_empty() {
    return Ok(None);
  }
  if stream_params.len() != 1 || pf.params.len() != 1 || pf.rest_param.is_some() {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_PARAMETER_COUNT: `{owner}` first slice requires ReadableByteStream to be the only parameter"),
    ));
  }
  if !is_async {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_REQUIRES_ASYNC: `{owner}` must use an async function schema"),
    ));
  }
  let [body_expr] = pf.body.as_slice() else {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_CONSUMER_SHAPE: `{owner}` must contain exactly one `consume-readable-byte-stream stream max-total-bytes max-chunk-bytes on-chunk` expression"
      ),
    ));
  };
  let inner_body = unwrap_perceus_rc_wrappers(body_expr);
  let PerceusExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &inner_body.kind
  else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_CONSUMER_SHAPE: `{owner}` must delegate its stream parameter to `consume-readable-byte-stream`"),
    ));
  };
  if callee_ns.as_ref() != "calcit.core" || callee_def.as_ref() != "consume-readable-byte-stream" || args.len() != 4 {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_CONSUMER_SHAPE: `{owner}` must call `consume-readable-byte-stream` with four arguments"),
    ));
  }
  let stream_arg = unwrap_perceus_rc_wrappers(&args[0]);
  let param0 = &pf.params[0];
  if !matches!(&stream_arg.kind, PerceusExprKind::Local { sym, idx } if *sym == param0.sym && *idx == param0.idx) {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_PARAMETER: `{owner}` must pass its ReadableByteStream parameter directly without storing, copying, or wrapping it"
      ),
    ));
  }
  let max_total_bytes = validate_stream_bound_perceus_literal(owner, &args[1], "consume-readable-byte-stream.max-total-bytes")?
    .filter(|&n| n > 0)
    .ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_STREAM_BOUND: `{owner}` max-total-bytes must be a positive integer literal"),
      )
    })?;
  let max_chunk_bytes = validate_stream_bound_perceus_literal(owner, &args[2], "consume-readable-byte-stream.max-chunk-bytes")?
    .filter(|&n| n > 0)
    .ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_STREAM_BOUND: `{owner}` max-chunk-bytes must be a positive integer literal"),
      )
    })?;
  if max_chunk_bytes > max_total_bytes {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_BOUND_ORDER: `{owner}` max-chunk-bytes ({max_chunk_bytes}) cannot exceed max-total-bytes ({max_total_bytes})"
      ),
    ));
  }
  let handler_arg = unwrap_perceus_rc_wrappers(&args[3]);
  let (handler_ns, handler_def) = match &handler_arg.kind {
    PerceusExprKind::GlobalRef { ns, def, .. } => (ns.to_string(), def.to_string()),
    PerceusExprKind::Lambda { captures, func } if captures.is_empty() && func.body.len() == 1 => {
      let body = unwrap_perceus_rc_wrappers(&func.body[0]);
      match &body.kind {
        PerceusExprKind::CallDirect {
          callee_ns,
          callee_def,
          args: call_args,
        } if func.params.len() == 1
          && call_args.len() == 1
          && matches!(
            &unwrap_perceus_rc_wrappers(&call_args[0]).kind,
            PerceusExprKind::Local { sym, idx } if *sym == func.params[0].sym && *idx == func.params[0].idx
          ) =>
        {
          (callee_ns.to_string(), callee_def.to_string())
        }
        _ => {
          return Err(PerceusCodegenError::new(
            owner,
            format!("E_COMPONENT_STREAM_HANDLER: `{owner}` requires a top-level `(Buffer) -> Bool` handler"),
          ));
        }
      }
    }
    _ => {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_COMPONENT_STREAM_HANDLER: `{owner}` requires a top-level `(Buffer) -> Bool` handler; inline or dynamic callbacks are not supported"
        ),
      ));
    }
  };
  let h_def = program
    .modules
    .get(handler_ns.as_str())
    .and_then(|m| m.defs.get(handler_def.as_str()))
    .ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_STREAM_HANDLER: `{owner}` cannot resolve handler `{handler_ns}/{handler_def}`"),
      )
    })?;
  let PerceusDefKind::Function(h_pf) = &h_def.kind else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_HANDLER: `{handler_ns}/{handler_def}` must declare a `(Buffer) -> Bool` function schema"),
    ));
  };
  let h_is_async = h_def.schema.resolve_to_fn().is_some_and(|s| s.is_async_invocation());
  let h_has_generics = h_def.schema.resolve_to_fn().is_some_and(|s| !s.generics.is_empty());
  let h_param_clean = h_pf
    .params
    .first()
    .map(|p| unwrap_schema_alias(p.ty.as_ref()).unwrap_or_else(|| p.ty.clone()));
  let h_ret_clean = unwrap_schema_alias(h_pf.return_ty.as_ref()).unwrap_or_else(|| h_pf.return_ty.clone());
  if h_is_async
    || h_has_generics
    || h_pf.rest_param.is_some()
    || h_pf.params.len() != 1
    || !matches!(h_param_clean.as_deref(), Some(CalcitTypeAnnotation::Buffer))
    || !matches!(h_ret_clean.as_ref(), CalcitTypeAnnotation::Bool)
  {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_COMPONENT_STREAM_HANDLER: `{handler_ns}/{handler_def}` must be a synchronous, monomorphic `(Buffer) -> Bool` function"
      ),
    ));
  }
  let CabiType::Result(ok_ty, err_ty) = result_cabi else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_RESULT: `{owner}` must return `Result<Unit, E>`"),
    ));
  };
  if !matches!(ok_ty.as_ref(), CabiType::Unit) {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_RESULT: `{owner}` ok result must be `Unit`"),
    ));
  }
  let CabiType::Enum { wit_variants, .. } = err_ty.as_ref() else {
    return Err(PerceusCodegenError::new(
      owner,
      format!("E_COMPONENT_STREAM_RESULT: `{owner}` error type must be an enum defining `:total-limit`"),
    ));
  };
  let total_limit_variant = wit_variants
    .iter()
    .position(|(tag, payloads)| tag.ref_str() == "total-limit" && payloads.is_empty())
    .map(|idx| idx as u32)
    .ok_or_else(|| {
      PerceusCodegenError::new(
        owner,
        format!("E_COMPONENT_STREAM_RESULT: `{owner}` error enum must define a payload-free `:total-limit` variant"),
      )
    })?;
  Ok(Some(CabiStreamConsumer {
    max_total_bytes,
    max_chunk_bytes,
    handler_ns,
    handler_def,
    total_limit_variant,
    stream_read_idx: 0,
    stream_cancel_read_idx: 0,
    stream_drop_readable_idx: 0,
    step_func_idx: 0,
    callback_func_idx: 0,
    callback_symbol: format!("[callback][async-lift]{base_symbol}"),
  }))
}

fn validate_consume_stream_call_static(
  owner: &str,
  args: &[PerceusExpr],
  options: &PerceusWasmOptions,
  plan: &ComponentModulePlan,
) -> Result<(), PerceusCodegenError> {
  if plan.is_scoped_stream_export(owner) {
    return Ok(());
  }
  if options.wasi && options.boundary == WasmBoundary::Component && options.world == WasiWorld::Http {
    if !plan.is_http_streaming {
      return Err(PerceusCodegenError::new(
        owner,
        "E_WASI_HTTP_CAPABILITY: `consume-readable-byte-stream` in `--world http` requires a streaming handler schema `Fn HttpRequest ReadableByteStream (-> (Result HttpResponse String))`",
      ));
    }
    if args.len() != 4 {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_WASI_HTTP_CAPABILITY: `consume-readable-byte-stream` expects 4 arguments (stream, max-total-bytes, max-chunk-bytes, on-chunk), got {}",
          args.len()
        ),
      ));
    }
    let max_total_lit = validate_stream_bound_perceus_literal(owner, &args[1], "consume-readable-byte-stream.max-total-bytes")?;
    let max_chunk_lit = validate_stream_bound_perceus_literal(owner, &args[2], "consume-readable-byte-stream.max-chunk-bytes")?;
    if let (Some(max_total), Some(max_chunk)) = (max_total_lit, max_chunk_lit)
      && max_chunk > max_total
    {
      return Err(PerceusCodegenError::new(
        owner,
        format!(
          "E_COMPONENT_STREAM_BOUND_ORDER: `consume-readable-byte-stream` max-chunk-bytes ({max_chunk}) cannot exceed max-total-bytes ({max_total})"
        ),
      ));
    }
    return Ok(());
  }
  if options.wasi && options.world == WasiWorld::Realtime {
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASI_REALTIME_CAPABILITY: `consume-readable-byte-stream` is not supported in `--world realtime` (`{}`)",
        crate::realtime_server::MODULE
      ),
    ));
  }
  Err(PerceusCodegenError::new(
    owner,
    "E_WASM_CAPABILITY: `consume-readable-byte-stream` is only supported in `calcit wasi --world http` streaming handlers or scoped async Component exports",
  ))
}

fn emit_wasi_http_consume_stream_expr(ctx: &mut PerceusWasmCtx<'_>, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
  if ctx.component.is_scoped_stream_export(ctx.owner) {
    ctx.emit(Instruction::Unreachable);
    ctx.emit(Instruction::I32Const(0));
    return Ok(());
  }
  let Some(sg) = ctx.component.http_stream_globals else {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      "E_WASI_HTTP_CAPABILITY: `consume-readable-byte-stream` in `--world http` requires a streaming handler schema `Fn HttpRequest ReadableByteStream (-> (Result HttpResponse String))`",
    ));
  };
  if args.len() != 4 {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      format!(
        "E_WASI_HTTP_CAPABILITY: `consume-readable-byte-stream` expects 4 arguments (stream, max-total-bytes, max-chunk-bytes, on-chunk), got {}",
        args.len()
      ),
    ));
  }
  let max_total_lit = validate_stream_bound_perceus_literal(ctx.owner, &args[1], "consume-readable-byte-stream.max-total-bytes")?;
  let max_chunk_lit = validate_stream_bound_perceus_literal(ctx.owner, &args[2], "consume-readable-byte-stream.max-chunk-bytes")?;
  if let (Some(max_total), Some(max_chunk)) = (max_total_lit, max_chunk_lit)
    && max_chunk > max_total
  {
    return Err(PerceusCodegenError::new(
      ctx.owner,
      format!(
        "E_COMPONENT_STREAM_BOUND_ORDER: `consume-readable-byte-stream` max-chunk-bytes ({max_chunk}) cannot exceed max-total-bytes ({max_total})"
      ),
    ));
  }

  let ht = "wasi:http/types@0.2.12";
  let io_s = "wasi:io/streams@0.2.12";
  let io_e = "wasi:io/error@0.2.12";
  let in_stream_read = ctx.component.imp(io_s, "[method]input-stream.blocking-read");
  let in_stream_drop = ctx.component.imp(io_s, "[resource-drop]input-stream");
  let in_body_drop = ctx.component.imp(ht, "[resource-drop]incoming-body");
  let error_drop = ctx.component.imp(io_e, "[resource-drop]error");
  let realloc_idx = ctx.component.fn_cabi_realloc.expect("cabi_realloc");
  let free_idx = ctx.component.fn_cabi_free.expect("cabi_free");
  let buf_copy_idx = ctx.component.fn_buf_from_cabi.expect("buf_from_cabi");

  let sce_layout = ctx
    .component
    .stream_consume_error_layout
    .as_ref()
    .expect("StreamConsumeError layout")
    .clone();
  let res_layout = ctx
    .component
    .res_unit_stream_err_layout
    .as_ref()
    .expect("Result<Unit, StreamConsumeError> layout")
    .clone();

  let stream_ptr = ctx.alloc_local(ValType::I32);
  let max_total_f64 = ctx.alloc_local(ValType::F64);
  let max_chunk_f64 = ctx.alloc_local(ValType::F64);
  let on_chunk_ptr = ctx.alloc_local(ValType::I32);

  // Evaluate arguments left-to-right before validation or early traps.
  ctx.emit_expr(&args[0])?;
  ctx.emit(Instruction::LocalSet(stream_ptr));
  ctx.emit_expr(&args[1])?;
  ctx.emit(Instruction::LocalSet(max_total_f64));
  ctx.emit_expr(&args[2])?;
  ctx.emit(Instruction::LocalSet(max_chunk_f64));
  ctx.emit_expr(&args[3])?;
  ctx.emit(Instruction::LocalSet(on_chunk_ptr));

  let max_total_i32 = ctx.alloc_local(ValType::I32);
  let max_chunk_i32 = ctx.alloc_local(ValType::I32);
  for (f_loc, i_loc) in [(max_total_f64, max_total_i32), (max_chunk_f64, max_chunk_i32)] {
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::F64Floor);
    ctx.emit(Instruction::F64Ne);
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::F64Const(Ieee64::from(1.0)));
    ctx.emit(Instruction::F64Lt);
    ctx.emit(Instruction::I32Or);
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::F64Const(Ieee64::from(i32::MAX as f64)));
    ctx.emit(Instruction::F64Gt);
    ctx.emit(Instruction::I32Or);
    ctx.emit(Instruction::If(BlockType::Empty));
    ctx.emit(Instruction::Unreachable);
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalGet(f_loc));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(i_loc));
  }
  ctx.emit(Instruction::LocalGet(max_chunk_i32));
  ctx.emit(Instruction::LocalGet(max_total_i32));
  ctx.emit(Instruction::I32GtU);
  ctx.emit(Instruction::LocalGet(stream_ptr));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(stream_ptr));
  ctx.emit(Instruction::GlobalGet(sg.stream_obj));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);

  let status_i32 = ctx.alloc_local(ValType::I32);
  let in_stream = ctx.alloc_local(ValType::I32);
  let in_body = ctx.alloc_local(ValType::I32);
  let retptr = ctx.alloc_local(ValType::I32);
  let total_i32 = ctx.alloc_local(ValType::I32);
  let rem_plus_1_i64 = ctx.alloc_local(ValType::I64);
  let read_len_i64 = ctx.alloc_local(ValType::I64);
  let raw_ptr = ctx.alloc_local(ValType::I32);
  let raw_len = ctx.alloc_local(ValType::I32);
  let buf_ptr = ctx.alloc_local(ValType::I32);
  let keep_going_i32 = ctx.alloc_local(ValType::I32);

  let has_func_table = ctx.registry.has_func_table();
  let cb_sig_idx = ctx.intern_sig(vec![ValType::I32, ValType::I32], vec![ValType::I32]);

  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(status_i32));

  ctx.emit(Instruction::GlobalGet(sg.active));
  ctx.emit(Instruction::If(BlockType::Empty));
  {
    ctx.emit(Instruction::GlobalGet(sg.in_stream));
    ctx.emit(Instruction::LocalSet(in_stream));
    ctx.emit(Instruction::GlobalGet(sg.in_body));
    ctx.emit(Instruction::LocalSet(in_body));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Const(16));
    ctx.emit_raw(Instruction::Call(realloc_idx));
    ctx.emit(Instruction::LocalSet(retptr));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(total_i32));

    ctx.emit(Instruction::Block(BlockType::Empty));
    ctx.emit(Instruction::Loop(BlockType::Empty));
    {
      // read_len = min((max_total - total + 1) as u64, max_chunk as u64)
      ctx.emit(Instruction::LocalGet(max_total_i32));
      ctx.emit(Instruction::I64ExtendI32U);
      ctx.emit(Instruction::LocalGet(total_i32));
      ctx.emit(Instruction::I64ExtendI32U);
      ctx.emit(Instruction::I64Sub);
      ctx.emit(Instruction::I64Const(1));
      ctx.emit(Instruction::I64Add);
      ctx.emit(Instruction::LocalTee(rem_plus_1_i64));
      ctx.emit(Instruction::LocalGet(max_chunk_i32));
      ctx.emit(Instruction::I64ExtendI32U);
      ctx.emit(Instruction::I64LtU);
      ctx.emit(Instruction::If(BlockType::Result(ValType::I64)));
      ctx.emit(Instruction::LocalGet(rem_plus_1_i64));
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(max_chunk_i32));
      ctx.emit(Instruction::I64ExtendI32U);
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::LocalSet(read_len_i64));

      ctx.emit(Instruction::LocalGet(in_stream));
      ctx.emit(Instruction::LocalGet(read_len_i64));
      ctx.emit(Instruction::LocalGet(retptr));
      ctx.emit_raw(Instruction::Call(in_stream_read));

      ctx.emit(Instruction::LocalGet(retptr));
      ctx.emit(Instruction::I32Load8U(mem_u8(0)));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::If(BlockType::Empty));
      {
        // Ok((raw_ptr, raw_len))
        ctx.emit(Instruction::LocalGet(retptr));
        ctx.emit(Instruction::I32Load(mem_i32(4)));
        ctx.emit(Instruction::LocalSet(raw_ptr));
        ctx.emit(Instruction::LocalGet(retptr));
        ctx.emit(Instruction::I32Load(mem_i32(8)));
        ctx.emit(Instruction::LocalTee(raw_len));
        ctx.emit(Instruction::LocalGet(max_total_i32));
        ctx.emit(Instruction::LocalGet(total_i32));
        ctx.emit(Instruction::I32Sub);
        ctx.emit(Instruction::I32GtU);
        ctx.emit(Instruction::If(BlockType::Empty));
        {
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::If(BlockType::Empty));
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::LocalGet(raw_len));
          ctx.emit_raw(Instruction::Call(free_idx));
          ctx.emit(Instruction::End);
          ctx.emit(Instruction::I32Const(2));
          ctx.emit(Instruction::LocalSet(status_i32));
          // Depths: 0=If(exceed), 1=If(Ok), 2=Loop, 3=Block
          ctx.emit(Instruction::Br(3));
        }
        ctx.emit(Instruction::End);

        ctx.emit(Instruction::LocalGet(raw_len));
        ctx.emit(Instruction::I32Const(0));
        ctx.emit(Instruction::I32GtU);
        ctx.emit(Instruction::If(BlockType::Empty));
        {
          ctx.emit(Instruction::LocalGet(total_i32));
          ctx.emit(Instruction::LocalGet(raw_len));
          ctx.emit(Instruction::I32Add);
          ctx.emit(Instruction::LocalSet(total_i32));

          // Copy CABI bytes into Perceus `Buffer` (`rc = 1`) and immediately free host CABI buffer.
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::LocalGet(raw_len));
          ctx.emit_raw(Instruction::Call(buf_copy_idx));
          ctx.emit(Instruction::LocalSet(buf_ptr));

          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::If(BlockType::Empty));
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::LocalGet(raw_len));
          ctx.emit_raw(Instruction::Call(free_idx));
          ctx.emit(Instruction::End);

          // Invoke `on_chunk(buf_ptr)` (each closure call consumes 1 ref to `on_chunk_ptr` and 1 ref to `buf_ptr`).
          if has_func_table {
            ctx.emit(Instruction::LocalGet(on_chunk_ptr));
            ctx.emit(Instruction::Call(FN_RC_DUP));
            ctx.emit(Instruction::LocalGet(on_chunk_ptr));
            ctx.emit(Instruction::LocalGet(buf_ptr));
            ctx.emit(Instruction::LocalGet(on_chunk_ptr));
            ctx.emit(Instruction::I32Load(mem_i32(8)));
            ctx.emit(Instruction::CallIndirect {
              type_index: cb_sig_idx,
              table_index: 0,
            });
            ctx.emit(Instruction::LocalSet(keep_going_i32));
          } else {
            ctx.emit(Instruction::LocalGet(buf_ptr));
            ctx.emit(Instruction::Call(FN_RC_DROP));
            ctx.emit(Instruction::Unreachable);
          }

          ctx.emit(Instruction::LocalGet(keep_going_i32));
          ctx.emit(Instruction::I32Eqz);
          ctx.emit(Instruction::If(BlockType::Empty));
          {
            ctx.emit(Instruction::I32Const(0));
            ctx.emit(Instruction::LocalSet(status_i32));
            // Depths: 0=If(stop), 1=If(raw_len>0), 2=If(Ok), 3=Loop, 4=Block
            ctx.emit(Instruction::Br(4));
          }
          ctx.emit(Instruction::End);
        }
        ctx.emit(Instruction::Else);
        {
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::If(BlockType::Empty));
          ctx.emit(Instruction::LocalGet(raw_ptr));
          ctx.emit(Instruction::I32Const(0));
          ctx.emit_raw(Instruction::Call(free_idx));
          ctx.emit(Instruction::End);
        }
        ctx.emit(Instruction::End);
      }
      ctx.emit(Instruction::Else);
      {
        // Err(stream-error): 0 = last-operation-failed(error), 1 = closed (EOF)
        ctx.emit(Instruction::LocalGet(retptr));
        ctx.emit(Instruction::I32Load8U(mem_u8(4)));
        ctx.emit(Instruction::I32Eqz);
        ctx.emit(Instruction::If(BlockType::Empty));
        ctx.emit(Instruction::LocalGet(retptr));
        ctx.emit(Instruction::I32Load(mem_i32(8)));
        ctx.emit_raw(Instruction::Call(error_drop));
        ctx.emit(Instruction::I32Const(1));
        ctx.emit(Instruction::LocalSet(status_i32));
        ctx.emit(Instruction::End);
        // Depths: 0=If(Ok/Else), 1=Loop, 2=Block
        ctx.emit(Instruction::Br(2));
      }
      ctx.emit(Instruction::End);

      ctx.emit(Instruction::Br(0));
    }
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::End);

    ctx.emit(Instruction::LocalGet(retptr));
    ctx.emit(Instruction::I32Const(16));
    ctx.emit_raw(Instruction::Call(free_idx));

    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::GlobalSet(sg.active));
    ctx.emit(Instruction::LocalGet(in_stream));
    ctx.emit_raw(Instruction::Call(in_stream_drop));
    ctx.emit(Instruction::LocalGet(in_body));
    ctx.emit_raw(Instruction::Call(in_body_drop));
  }
  ctx.emit(Instruction::End);

  // Drop consumed Perceus heap arguments (`on_chunk_ptr` and `stream_ptr`).
  ctx.emit(Instruction::LocalGet(on_chunk_ptr));
  ctx.emit(Instruction::Call(FN_RC_DROP));
  ctx.emit(Instruction::LocalGet(stream_ptr));
  ctx.emit(Instruction::Call(FN_RC_DROP));

  // Construct `Result<Unit, StreamConsumeError>` (`rc = 1`).
  let res_ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).expect("Result :ok") as i32;
  let res_ok_off = EnumLayout::payload_offset(0);
  let res_err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).expect("Result :err") as i32;
  let res_err_off = EnumLayout::payload_offset(0);
  let sce_limit_idx = sce_layout
    .resolve_variant_index(&EdnTag::new("total-limit"), None)
    .expect("StreamConsumeError :total-limit") as i32;

  let res_ptr = ctx.alloc_local(ValType::I32);
  let err_ptr = ctx.alloc_local(ValType::I32);

  ctx.emit(Instruction::LocalGet(status_i32));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
  {
    ctx.emit(Instruction::I32Const(res_layout.total_bytes));
    ctx.emit(Instruction::Call(FN_ALLOC));
    ctx.emit(Instruction::LocalTee(res_ptr));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Store(mem_i32(0)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
    ctx.emit(Instruction::I32Store(mem_i32(4)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(res_ok_idx));
    ctx.emit(Instruction::I32Store(mem_i32(8)));
    ctx.emit(Instruction::LocalGet(res_ptr));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Store(mem_i32(res_ok_off)));
    ctx.emit(Instruction::LocalGet(res_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    ctx.emit(Instruction::LocalGet(status_i32));
    ctx.emit(Instruction::I32Const(2));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(BlockType::Result(ValType::I32)));
    {
      ctx.emit(Instruction::I32Const(sce_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(err_ptr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(err_ptr));
      ctx.emit(Instruction::I32Const(sce_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(err_ptr));
      ctx.emit(Instruction::I32Const(sce_limit_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));

      ctx.emit(Instruction::I32Const(res_layout.total_bytes));
      ctx.emit(Instruction::Call(FN_ALLOC));
      ctx.emit(Instruction::LocalTee(res_ptr));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Store(mem_i32(0)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(res_layout.kind_and_size));
      ctx.emit(Instruction::I32Store(mem_i32(4)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::I32Const(res_err_idx));
      ctx.emit(Instruction::I32Store(mem_i32(8)));
      ctx.emit(Instruction::LocalGet(res_ptr));
      ctx.emit(Instruction::LocalGet(err_ptr));
      ctx.emit(Instruction::I32Store(mem_i32(res_err_off)));
      ctx.emit(Instruction::LocalGet(res_ptr));
    }
    ctx.emit(Instruction::Else);
    {
      ctx.emit(Instruction::Unreachable);
    }
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);

  Ok(())
}
