//! Runtime memory layout constants, descriptor IDs, function indices, nominal struct/enum
//! templates, ownership classification, and [`TypeRegistry`].

use super::*;

// ---------------------------------------------------------------------------
// Runtime Layout Constants & Indices
// ---------------------------------------------------------------------------

/// Free-list bucket table lives at `64..576` (128 `i32` head pointers for
/// 8-byte size classes up to 1016 bytes). Address-ordered coalescing large-block
/// (`>= 1024` bytes) free-list head lives at `640`. Heap bump allocation starts at 1024.
pub(super) const FREE_LIST_TABLE_BASE: i32 = 64;
pub(super) const FREE_LIST_BUCKETS: i32 = 128;
pub(crate) const FREE_LIST_MAX_BYTES: i32 = FREE_LIST_BUCKETS * 8;
pub(crate) const LARGE_BLOCK_SIZE_TAG: i32 = 0xFFFF;
pub(super) const LARGE_BLOCK_KIND_ONLY: i32 = LARGE_BLOCK_SIZE_TAG << 16;
pub(super) const LARGE_BLOCK_PREFIX_BYTES: i32 = 8;
pub(super) const LARGE_BLOCK_MIN_SPLIT_REM: i32 = FREE_LIST_MAX_BYTES + LARGE_BLOCK_PREFIX_BYTES;
pub(super) const LARGE_FREE_LIST_HEAD: i32 = 640;
pub(crate) const HEAP_BASE: i32 = 1024;
pub(crate) const MIN_ALLOC_BYTES: i32 = 16;

pub(crate) fn compute_header_size_tag(total_bytes: i32) -> i32 {
  if total_bytes < FREE_LIST_MAX_BYTES {
    total_bytes
  } else {
    LARGE_BLOCK_SIZE_TAG
  }
}

/// Built-in heap object descriptor IDs stored in `header_word1 & 0xFFFF`.
pub(crate) const DESC_STRING: i32 = 1;
pub(crate) const DESC_LIST_SCALAR: i32 = 2;
pub(crate) const DESC_LIST_HEAP: i32 = 3;
pub(crate) const DESC_SET_SCALAR: i32 = 4;
pub(crate) const DESC_SET_HEAP: i32 = 5;
pub(crate) const DESC_MAP_SS: i32 = 6;
pub(crate) const DESC_MAP_SH: i32 = 7;
pub(crate) const DESC_MAP_HS: i32 = 8;
pub(crate) const DESC_MAP_HH: i32 = 9;
pub(crate) const DESC_CLOSURE_SCALAR: i32 = 10;
pub(crate) const DESC_ANY: i32 = 11;
pub(crate) const DESC_DYN_TRAIT: i32 = 12;
pub(crate) const DESC_REF_SCALAR: i32 = 13;
pub(crate) const DESC_REF_HEAP: i32 = 14;
pub(crate) const DESC_BUFFER: i32 = 15;
pub(super) const DESC_ANON_ENUM: i32 = 16;
pub(super) const DESC_BUF_LIST: i32 = 17;
pub(super) const FIRST_NOMINAL_DESC_ID: i32 = 20;

pub(super) const BOXED_EXISTENTIAL_BYTES: i32 = 24;
pub(super) const ANY_KIND_AND_SIZE: i32 = (BOXED_EXISTENTIAL_BYTES << 16) | DESC_ANY;
pub(super) const DYN_TRAIT_KIND_AND_SIZE: i32 = (BOXED_EXISTENTIAL_BYTES << 16) | DESC_DYN_TRAIT;
pub(super) const F64_FMT_SCRATCH_BASE: i32 = 576;
pub(super) const F64_FMT_SCRATCH_END: i32 = 640;

pub(crate) fn map_desc_id(key_heap: bool, val_heap: bool) -> i32 {
  match (key_heap, val_heap) {
    (false, false) => DESC_MAP_SS,
    (false, true) => DESC_MAP_SH,
    (true, false) => DESC_MAP_HS,
    (true, true) => DESC_MAP_HH,
  }
}

pub(super) const GLOBAL_HEAP_PTR: u32 = 0;
pub(super) const GLOBAL_LIVE_ALLOCS: u32 = 1;
pub(super) const GLOBAL_TOTAL_ALLOCS: u32 = 2;
pub(super) const GLOBAL_REUSE_HITS: u32 = 3;
pub(super) const GLOBAL_LARGE_FREE_FINGER: u32 = 4;
pub(super) const GLOBAL_REFS_INITED: u32 = 5;
pub(super) const GLOBAL_NUMBER_STACK: u32 = 6;

pub(crate) const FN_ALLOC: u32 = 0;
pub(crate) const FN_FREE: u32 = 1;
pub(crate) const FN_RC_DUP: u32 = 2;
pub(crate) const FN_RC_DROP_CHILDREN: u32 = 3;
pub(crate) const FN_RC_DROP: u32 = 4;
pub(crate) const FN_RC_DROP_REUSE: u32 = 5;
pub(crate) const FN_ALLOC_REUSE: u32 = 6;
pub(crate) const FN_LIVE_ALLOCS: u32 = 7;
pub(crate) const FN_TOTAL_ALLOCS: u32 = 8;
pub(crate) const FN_REUSE_HITS: u32 = 9;
pub(crate) const FN_HEAP_PTR: u32 = 10;
pub(crate) const FN_STR_FROM_RODATA: u32 = 11;
pub(crate) const FN_STR_CONCAT: u32 = 12;
pub(crate) const FN_STR_EQ_BORROW: u32 = 13;
pub(crate) const FN_STR_CHAR_COUNT: u32 = 14;
pub(crate) const FN_LIST_PREPARE_APPEND: u32 = 15;
pub(crate) const FN_LIST_PREPARE_PREPEND: u32 = 16;
pub(crate) const FN_MAP_PREPARE_INSERT: u32 = 17;
pub(crate) const FN_MAP_PREPARE_OVERWRITE: u32 = 18;
pub(crate) const FN_MAP_REMOVE_AT: u32 = 19;
pub(crate) const FN_SET_REMOVE_AT: u32 = 20;
pub(crate) const FN_STR_CHAR_TO_BYTE: u32 = 21;
pub(crate) const FN_F64_TO_STR: u32 = 22;
pub(crate) const FN_POW_F64: u32 = 23;
pub(crate) const FN_WASI_WRITE_ALL: u32 = 24;
pub(crate) const FN_ANY_EQ_BORROW: u32 = 25;
pub(crate) const FN_DISPATCH_EQ_BORROW: u32 = 26;
pub(crate) const FN_DISPATCH_HASH_BORROW: u32 = 27;
pub(crate) const FN_SIN_F64: u32 = 28;
pub(super) const BUFFER_UTF8_ERROR: &[u8] = b"invalid UTF-8 bytes";
pub(crate) const FN_COS_F64: u32 = 29;
pub(crate) const FN_LIST_BOUNDS_TRAP: u32 = 30;
pub(crate) const RUNTIME_FN_COUNT: u32 = 31;

pub(crate) fn mem_u8(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 0,
    memory_index: 0,
  }
}

pub(crate) fn mem_i32(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 2,
    memory_index: 0,
  }
}

pub(crate) fn mem_f64(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 3,
    memory_index: 0,
  }
}

// ---------------------------------------------------------------------------
// Type Mapping & Nominal Layout Registry
// ---------------------------------------------------------------------------

pub(crate) fn is_encoded_data_type(ty: &CalcitTypeAnnotation) -> bool {
  matches!(
    ty,
    CalcitTypeAnnotation::Custom(c)
      if matches!(c.as_ref(), calcit_core::calcit::Calcit::Tag(t) if t.ref_str() == "encoded-data")
  )
}

pub(crate) fn unwrap_schema_alias(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  if is_encoded_data_type(ty) {
    return Some(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/EdnValue"),
      Arc::new(Vec::new()),
    )));
  }
  if let CalcitTypeAnnotation::AssocType(base, assoc, args) = ty {
    let projected = CalcitTypeAnnotation::project_associated_type_with_args(base.clone(), assoc.clone(), args.clone());
    if projected.as_ref() != ty {
      return Some(unwrap_schema_alias(projected.as_ref()).unwrap_or(projected));
    }
    return None;
  }
  let CalcitTypeAnnotation::TypeRef(name, args) = ty else {
    return None;
  };
  let arc_ty = Arc::new(ty.clone());
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&arc_ty);
  if !Arc::ptr_eq(&expanded, &arc_ty) && expanded.as_ref() != ty {
    return Some(expanded);
  }
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if !stripped.contains('/') && !matches!(stripped, "Option" | "Result") {
    return ACTIVE_MODULE_NAMESPACES.with(|slot| {
      for ns in slot.borrow().iter() {
        let qualified = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{stripped}")), args.clone()));
        let q_exp = CalcitTypeAnnotation::expand_value_type_aliases(&qualified);
        if !Arc::ptr_eq(&q_exp, &qualified) && q_exp.as_ref() != qualified.as_ref() {
          return Some(q_exp);
        }
      }
      None
    });
  }
  None
}

pub(super) fn qualify_unqualified_type_refs(
  ty: &Arc<CalcitTypeAnnotation>,
  ns: &str,
  generics: &[Arc<str>],
) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let mapped_args: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| qualify_unqualified_type_refs(a, ns, generics)).collect();
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if !ns.is_empty()
        && !matches!(stripped, "Option" | "Result")
        && !generics.iter().any(|g| g.as_ref() == stripped)
        && let Some((res_ns, res_def)) = calcit_core::program::resolve_type_name_in_ns(ns, stripped)
      {
        return Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{res_ns}/{res_def}")),
          Arc::new(mapped_args),
        ));
      }
      if !stripped.contains('/') && !matches!(stripped, "Option" | "Result") && !generics.iter().any(|g| g.as_ref() == stripped) {
        Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{ns}/{stripped}")),
          Arc::new(mapped_args),
        ))
      } else {
        Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(mapped_args)))
      }
    }
    CalcitTypeAnnotation::List(inner) => Arc::new(CalcitTypeAnnotation::List(qualify_unqualified_type_refs(inner, ns, generics))),
    CalcitTypeAnnotation::Set(inner) => Arc::new(CalcitTypeAnnotation::Set(qualify_unqualified_type_refs(inner, ns, generics))),
    CalcitTypeAnnotation::Map(k, v) => Arc::new(CalcitTypeAnnotation::Map(
      qualify_unqualified_type_refs(k, ns, generics),
      qualify_unqualified_type_refs(v, ns, generics),
    )),
    CalcitTypeAnnotation::Tuple(items) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
      items.iter().map(|it| qualify_unqualified_type_refs(it, ns, generics)).collect(),
    ))),
    CalcitTypeAnnotation::Struct(def, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::Struct(
      def.clone(),
      Arc::new(args.iter().map(|a| qualify_unqualified_type_refs(a, ns, generics)).collect()),
    )),
    CalcitTypeAnnotation::Enum(def, args) if !args.is_empty() => Arc::new(CalcitTypeAnnotation::Enum(
      def.clone(),
      Arc::new(args.iter().map(|a| qualify_unqualified_type_refs(a, ns, generics)).collect()),
    )),
    _ => ty.clone(),
  }
}

pub(super) fn numeric_refinement_for_core_converter(name: &str) -> Option<calcit_core::calcit::CalcitNumericRefinement> {
  use calcit_core::calcit::CalcitNumericRefinement::*;
  match name {
    "number->int8" => Some(Int8),
    "number->int16" => Some(Int16),
    "number->int32" => Some(Int32),
    "number->int64" => Some(Int64),
    "number->uint8" => Some(UInt8),
    "number->uint16" => Some(UInt16),
    "number->uint32" => Some(UInt32),
    "number->uint64" => Some(UInt64),
    "number->float32" => Some(Float32),
    "number->float64" => Some(Float64),
    _ => None,
  }
}

pub(crate) fn wasm_val_type(ty: &CalcitTypeAnnotation) -> ValType {
  match ty {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => ValType::F64,
    CalcitTypeAnnotation::TypeRef(..) | CalcitTypeAnnotation::AssocType(..) => unwrap_schema_alias(ty)
      .map(|expanded| wasm_val_type(expanded.as_ref()))
      .unwrap_or(ValType::I32),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref())
      .map(|resolved| wasm_val_type(resolved.as_ref()))
      .unwrap_or(ValType::I32),
    _ => ValType::I32,
  }
}

#[derive(Clone, Debug)]
pub(crate) struct UserFnInfo {
  pub(crate) func_idx: u32,
  pub(crate) param_types: Vec<ValType>,
  pub(crate) borrowed_heap_params: Vec<bool>,
  pub(crate) ret_type: ValType,
}

#[derive(Clone, Debug)]
pub(super) struct ClosureLayout {
  pub(super) desc_id: i32,
  pub(super) captures: Vec<(ValType, RcOwnershipClass)>,
  pub(super) total_bytes: i32,
  pub(super) kind_and_size: i32,
}

impl ClosureLayout {
  pub(super) fn has_heap_captures(&self) -> bool {
    self.captures.iter().any(|(_, own)| own.is_heap_managed())
  }

  pub(super) fn capture_offset(index: usize) -> u64 {
    16 + (index as u64) * 8
  }
}

#[derive(Clone, Debug)]
pub(super) struct LambdaEntry {
  pub(super) owner: String,
  pub(super) func: PerceusFn,
  pub(super) captures: Vec<(PerceusParam, ValType, Arc<CalcitTypeAnnotation>)>,
  pub(super) ret_eff_ty: Arc<CalcitTypeAnnotation>,
  pub(super) closure_layout_idx: usize,
  pub(super) table_idx: u32,
}

#[derive(Clone, Debug)]
pub(super) struct GlobalFnWrapper {
  pub(super) target_ns: String,
  pub(super) target_def: String,
  pub(super) table_idx: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct StructFieldLayout {
  pub(crate) tag: EdnTag,
  pub(crate) ty: Arc<CalcitTypeAnnotation>,
  pub(crate) val_type: ValType,
  pub(crate) ownership: RcOwnershipClass,
}

#[derive(Clone, Debug)]
pub(crate) struct StructLayout {
  pub(crate) desc_id: i32,
  pub(crate) base_key: String,
  pub(crate) short_name_tag_id: i32,
  pub(crate) struct_def_id: i32,
  pub(crate) field_tag_ids: Vec<i32>,
  pub(crate) fields: Vec<StructFieldLayout>,
  pub(crate) total_bytes: i32,
  pub(crate) kind_and_size: i32,
}

impl StructLayout {
  pub(crate) fn has_heap_fields(&self) -> bool {
    self.fields.iter().any(|f| f.ownership.is_heap_managed())
  }

  pub(crate) fn field_offset(&self, index: usize) -> u64 {
    let base = if self.base_key == "calcit.core/Tuple" { 16 } else { 8 };
    base + (index as u64) * 8
  }

  pub(crate) fn nominal_field_offset(index: usize) -> u64 {
    8 + (index as u64) * 8
  }

  pub(crate) fn resolve_field_index(&self, field: &EdnTag, hint: Option<usize>) -> Option<usize> {
    if let Some(idx) = hint
      && self.fields.get(idx).is_some_and(|f| &f.tag == field)
    {
      return Some(idx);
    }
    self.fields.iter().position(|f| &f.tag == field)
  }
}

#[derive(Clone, Debug)]
pub(crate) struct EnumVariantLayout {
  pub(crate) tag: EdnTag,
  pub(crate) payload_types: Vec<Arc<CalcitTypeAnnotation>>,
  pub(crate) payloads: Vec<(ValType, RcOwnershipClass)>,
}

#[derive(Clone, Debug)]
pub(crate) struct EnumLayout {
  pub(crate) desc_id: i32,
  pub(crate) enum_def_id: i32,
  pub(crate) base_key: String,
  pub(crate) variants: Vec<EnumVariantLayout>,
  pub(crate) total_bytes: i32,
  pub(crate) kind_and_size: i32,
}

impl EnumLayout {
  pub(crate) fn has_heap_payloads(&self) -> bool {
    self
      .variants
      .iter()
      .any(|v| v.payloads.iter().any(|(_, own)| own.is_heap_managed()))
  }

  pub(crate) fn payload_offset(index: usize) -> u64 {
    16 + (index as u64) * 8
  }

  pub(crate) fn resolve_variant_index(&self, tag: &EdnTag, hint: Option<usize>) -> Option<usize> {
    if let Some(idx) = hint
      && self.variants.get(idx).is_some_and(|v| &v.tag == tag)
    {
      return Some(idx);
    }
    self.variants.iter().position(|v| &v.tag == tag)
  }
}

#[derive(Clone, Debug)]
pub(crate) struct StructFieldTemplate {
  pub(crate) tag: EdnTag,
  pub(crate) ty: Arc<CalcitTypeAnnotation>,
}

#[derive(Clone, Debug)]
pub(crate) struct StructTemplate {
  pub(crate) base_key: String,
  pub(crate) generics: Vec<Arc<str>>,
  pub(crate) fields: Vec<StructFieldTemplate>,
}

pub(super) struct CoreBuiltinTemplates {
  pub(super) structs: HashMap<String, StructTemplate>,
  pub(super) enums: HashMap<String, EnumTemplate>,
}

pub(super) static CORE_BUILTIN_TEMPLATES: LazyLock<CoreBuiltinTemplates> = LazyLock::new(CoreBuiltinTemplates::build);

impl CoreBuiltinTemplates {
  pub(super) fn build() -> Self {
    let mut structs = HashMap::new();
    let mut enums = HashMap::new();
    let Ok(snapshot) = calcit_core::core_snapshot() else {
      return Self { structs, enums };
    };
    let Some(core_file) = snapshot.files.get(CORE_NS) else {
      return Self { structs, enums };
    };
    for (def_name, entry) in &core_file.defs {
      let Ok(calcit_code) = calcit_core::data::cirru::code_to_calcit(&entry.code, CORE_NS, def_name, vec![]) else {
        continue;
      };
      let Some(resolved) = resolve_type_def_from_code(&calcit_code) else {
        continue;
      };
      let qualified = format!("{CORE_NS}/{def_name}");
      match resolved {
        calcit_core::Calcit::StructDef(def) => {
          let tmpl = StructTemplate::from_def(&def, Some(CORE_NS));
          structs.insert(qualified, tmpl.clone());
          structs.insert(def_name.clone(), tmpl);
        }
        calcit_core::Calcit::EnumDef(def) => {
          let tmpl = EnumTemplate::from_def(&def, Some(CORE_NS));
          enums.insert(qualified, tmpl.clone());
          enums.insert(def_name.clone(), tmpl);
        }
        _ => {}
      }
    }
    Self { structs, enums }
  }
}

impl StructTemplate {
  pub(super) fn from_def(def: &CalcitStructDef, fallback_ns: Option<&str>) -> Self {
    let base_key = def
      .definition_ref
      .as_deref()
      .map(str::to_owned)
      .or_else(|| fallback_ns.map(|ns| format!("{ns}/{}", def.name.ref_str())))
      .unwrap_or_else(|| def.name.ref_str().to_owned());
    let def_ns = base_key.split_once('/').map(|(ns, _)| ns);
    let fields = def
      .fields
      .iter()
      .enumerate()
      .map(|(i, tag)| {
        let raw_ty = def
          .field_types
          .get(i)
          .cloned()
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
        let ty = if let Some(ns) = def_ns {
          qualify_unqualified_type_refs(&raw_ty, ns, def.generics.as_ref())
        } else {
          raw_ty
        };
        StructFieldTemplate { tag: tag.clone(), ty }
      })
      .collect();
    Self {
      base_key,
      generics: def.generics.as_ref().clone(),
      fields,
    }
  }

  pub(crate) fn builtin_core_struct(stripped: &str) -> Option<Self> {
    CORE_BUILTIN_TEMPLATES.structs.get(stripped).cloned()
  }
}

#[derive(Clone, Debug)]
pub(crate) struct EnumVariantTemplate {
  pub(crate) tag: EdnTag,
  pub(crate) payload_types: Vec<Arc<CalcitTypeAnnotation>>,
}

#[derive(Clone, Debug)]
pub(crate) struct EnumTemplate {
  pub(crate) base_key: String,
  pub(crate) generics: Vec<Arc<str>>,
  pub(crate) variants: Vec<EnumVariantTemplate>,
}

impl EnumTemplate {
  pub(super) fn from_def(def: &CalcitEnumDef, fallback_ns: Option<&str>) -> Self {
    let raw_base_owned;
    let raw_base = if let Some(r) = def.definition_ref() {
      r.as_ref()
    } else if let Some(ns) = fallback_ns {
      raw_base_owned = format!("{ns}/{}", def.name().ref_str());
      raw_base_owned.as_str()
    } else {
      def.name().ref_str()
    };
    let variant_names: Vec<&str> = def.variants().iter().map(|v| v.tag.ref_str()).collect();
    let base_key = if matches!(raw_base, "Option" | "calcit.core/Option")
      && (variant_names == ["none", "some"] || variant_names == ["some", "none"])
    {
      "calcit.core/Option".to_owned()
    } else if matches!(raw_base, "Result" | "calcit.core/Result") && (variant_names == ["err", "ok"] || variant_names == ["ok", "err"])
    {
      "calcit.core/Result".to_owned()
    } else {
      raw_base.to_owned()
    };
    let def_ns = raw_base.split_once('/').map(|(ns, _)| ns);
    let variants = def
      .variants()
      .iter()
      .map(|v| EnumVariantTemplate {
        tag: v.tag.clone(),
        payload_types: v
          .payload_types
          .iter()
          .map(|pt| {
            if let Some(ns) = def_ns {
              qualify_unqualified_type_refs(pt, ns, def.generics())
            } else {
              pt.clone()
            }
          })
          .collect(),
      })
      .collect();
    Self {
      base_key,
      generics: def.generics().to_vec(),
      variants,
    }
  }

  pub(crate) fn builtin_core_enum(stripped: &str) -> Option<Self> {
    CORE_BUILTIN_TEMPLATES.enums.get(stripped).cloned()
  }
}

pub(crate) fn extract_applied_type_args(ty: &CalcitTypeAnnotation) -> Vec<Arc<CalcitTypeAnnotation>> {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return extract_applied_type_args(expanded.as_ref());
  }
  match ty {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.as_ref().clone()
    }
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref())
      .map(|resolved| extract_applied_type_args(resolved.as_ref()))
      .unwrap_or_default(),
    _ => Vec::new(),
  }
}

pub(crate) fn extract_list_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::List(elem) => Some(elem.clone()),
    CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned(),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_list_elem_type(r.as_ref())),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref()).and_then(|r| extract_list_elem_type(r.as_ref())),
    _ => None,
  }
}

pub(crate) fn extract_set_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::Set(elem) => Some(elem.clone()),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_set_elem_type(r.as_ref())),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref()).and_then(|r| extract_set_elem_type(r.as_ref())),
    _ => None,
  }
}

pub(crate) fn extract_map_kv_types(ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  match ty {
    CalcitTypeAnnotation::Map(k, v) => Some((k.clone(), v.clone())),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_map_kv_types(r.as_ref())),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref()).and_then(|r| extract_map_kv_types(r.as_ref())),
    _ => None,
  }
}

pub(super) fn extract_ref_payload_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::Ref(inner, _) => Some(inner.clone()),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_ref_payload_type(r.as_ref())),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref()).and_then(|r| extract_ref_payload_type(r.as_ref())),
    _ => None,
  }
}

pub(super) fn merge_type_arg_slices(
  a_args: &[Arc<CalcitTypeAnnotation>],
  b_args: &[Arc<CalcitTypeAnnotation>],
) -> Vec<Arc<CalcitTypeAnnotation>> {
  let len = a_args.len().max(b_args.len());
  (0..len)
    .map(|i| match (a_args.get(i), b_args.get(i)) {
      (Some(a), Some(b)) => merge_type_evidence(a, b),
      (Some(a), None) => a.clone(),
      (None, Some(b)) => b.clone(),
      (None, None) => Arc::new(CalcitTypeAnnotation::Dynamic),
    })
    .collect()
}

/// Merge concrete generic type evidence across two operands or branches (e.g.
/// `Option<Never>` from `None` and `Option<String>` from `Some |hi`, `List<Never>`
/// from `([])` and `List<String>`, or `Result<Point, Never>` and `Result<Never, String>`).
pub(super) fn merge_type_evidence(lhs: &Arc<CalcitTypeAnnotation>, rhs: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let lhs_exp = unwrap_schema_alias(lhs.as_ref()).unwrap_or_else(|| lhs.clone());
  let rhs_exp = unwrap_schema_alias(rhs.as_ref()).unwrap_or_else(|| rhs.clone());
  let lhs = &lhs_exp;
  let rhs = &rhs_exp;
  match (lhs.as_ref(), rhs.as_ref()) {
    (
      CalcitTypeAnnotation::Never
      | CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::AssocType(_, _, _),
      _,
    ) => rhs.clone(),
    (
      _,
      CalcitTypeAnnotation::Never
      | CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::AssocType(_, _, _),
    ) => lhs.clone(),
    (CalcitTypeAnnotation::List(_), CalcitTypeAnnotation::Tuple(_)) => rhs.clone(),
    (CalcitTypeAnnotation::Tuple(_), CalcitTypeAnnotation::List(_)) => lhs.clone(),
    (CalcitTypeAnnotation::Tuple(a), CalcitTypeAnnotation::Tuple(b)) => {
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(merge_type_arg_slices(a, b))))
    }
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => Arc::new(CalcitTypeAnnotation::List(merge_type_evidence(a, b))),
    (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => Arc::new(CalcitTypeAnnotation::Set(merge_type_evidence(a, b))),
    (CalcitTypeAnnotation::Map(ka, va), CalcitTypeAnnotation::Map(kb, vb)) => {
      Arc::new(CalcitTypeAnnotation::Map(merge_type_evidence(ka, kb), merge_type_evidence(va, vb)))
    }
    (CalcitTypeAnnotation::Enum(def, a_args), CalcitTypeAnnotation::Enum(_, b_args) | CalcitTypeAnnotation::TypeRef(_, b_args)) => {
      Arc::new(CalcitTypeAnnotation::Enum(
        def.clone(),
        Arc::new(merge_type_arg_slices(a_args, b_args)),
      ))
    }
    (CalcitTypeAnnotation::Struct(def, a_args), CalcitTypeAnnotation::Struct(_, b_args) | CalcitTypeAnnotation::TypeRef(_, b_args)) => {
      Arc::new(CalcitTypeAnnotation::Struct(
        def.clone(),
        Arc::new(merge_type_arg_slices(a_args, b_args)),
      ))
    }
    (CalcitTypeAnnotation::TypeRef(..), CalcitTypeAnnotation::Struct(_, b_args) | CalcitTypeAnnotation::Enum(_, b_args))
      if b_args.is_empty() =>
    {
      rhs.clone()
    }
    (CalcitTypeAnnotation::TypeRef(_, a_args), CalcitTypeAnnotation::Struct(def, b_args)) => Arc::new(CalcitTypeAnnotation::Struct(
      def.clone(),
      Arc::new(merge_type_arg_slices(a_args, b_args)),
    )),
    (CalcitTypeAnnotation::TypeRef(name, a_args), CalcitTypeAnnotation::TypeRef(_, b_args) | CalcitTypeAnnotation::Enum(_, b_args)) => {
      Arc::new(CalcitTypeAnnotation::TypeRef(
        name.clone(),
        Arc::new(merge_type_arg_slices(a_args, b_args)),
      ))
    }
    (CalcitTypeAnnotation::Fn(fa), CalcitTypeAnnotation::Fn(fb)) => {
      let mut merged = fa.as_ref().clone();
      merged.arg_types = merge_type_arg_slices(&fa.arg_types, &fb.arg_types);
      merged.return_type = merge_type_evidence(&fa.return_type, &fb.return_type);
      if merged.rest_type.is_none() {
        merged.rest_type.clone_from(&fb.rest_type);
      }
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(merged)))
    }
    _ => lhs.clone(),
  }
}

pub(super) fn contains_incomplete_type_slot(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _) => contains_incomplete_type_slot(inner.as_ref()),
    CalcitTypeAnnotation::Map(k, v) => contains_incomplete_type_slot(k.as_ref()) || contains_incomplete_type_slot(v.as_ref()),
    CalcitTypeAnnotation::Enum(_, args)
    | CalcitTypeAnnotation::Struct(_, args)
    | CalcitTypeAnnotation::TypeRef(_, args)
    | CalcitTypeAnnotation::Tuple(args) => args.iter().any(|a| contains_incomplete_type_slot(a.as_ref())),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| contains_incomplete_type_slot(a.as_ref())) || contains_incomplete_type_slot(sig.return_type.as_ref())
    }
    _ => false,
  }
}

pub(crate) type LocalEffTypeMap = HashMap<PerceusLocal, Vec<Arc<CalcitTypeAnnotation>>>;

pub(crate) fn classify_ownership(ty: &CalcitTypeAnnotation) -> RcOwnershipClass {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return classify_ownership(expanded.as_ref());
  }
  if let CalcitTypeAnnotation::TypeSlot(slot) = ty
    && let Some(resolved) = resolve_type_slot(slot.as_ref())
  {
    return classify_ownership(resolved.as_ref());
  }
  raw_classify_ownership(ty)
}

pub(crate) fn effective_ownership(raw: RcOwnershipClass, eff_ty: &CalcitTypeAnnotation) -> RcOwnershipClass {
  let eff_own = classify_ownership(eff_ty);
  if eff_own.is_scalar() && !matches!(eff_ty, CalcitTypeAnnotation::Never) {
    RcOwnershipClass::UnboxedScalar
  } else if raw.is_heap_managed() {
    RcOwnershipClass::HeapManaged
  } else {
    eff_own
  }
}

pub(super) fn is_result_type_annotation(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, _) => matches!(name.trim_start_matches('\''), "calcit.core/Result" | "Result"),
    CalcitTypeAnnotation::Enum(def, _) => {
      matches!(def.name().ref_str(), "calcit.core/Result" | "Result")
    }
    _ => false,
  }
}

pub(crate) fn resolve_enum_variant_payload_type(
  enum_def: Option<&Arc<CalcitEnumDef>>,
  scrut_ty: &CalcitTypeAnnotation,
  tag: &EdnTag,
  variant_index: Option<usize>,
  payload_idx: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let applied = extract_applied_type_args(scrut_ty);
  if scrut_ty.is_option_type() {
    return (tag.ref_str() == "some" && payload_idx == 0)
      .then(|| applied.first().cloned())
      .flatten();
  }
  if is_result_type_annotation(scrut_ty) && payload_idx == 0 {
    return match tag.ref_str() {
      "ok" => applied.first().cloned(),
      "err" => applied.get(1).cloned(),
      _ => None,
    };
  }
  let def = enum_def.cloned().or_else(|| match scrut_ty {
    CalcitTypeAnnotation::Enum(d, _) => Some(d.clone()),
    _ => None,
  })?;
  let variant = variant_index
    .and_then(|idx| def.variants().get(idx))
    .filter(|v| v.tag == *tag)
    .or_else(|| def.variants().iter().find(|v| v.tag == *tag))?;
  let raw_pt = variant.payload_types.get(payload_idx)?;
  if def.generics().is_empty() || applied.is_empty() {
    Some(raw_pt.clone())
  } else {
    let mut bindings = HashMap::new();
    for (g, arg) in def.generics().iter().zip(applied.iter()) {
      bindings.insert(g.clone(), arg.clone());
    }
    Some(raw_pt.substitute_type_vars(&bindings))
  }
}

pub(super) fn extract_literal_tag(mut expr: &PerceusExpr) -> Option<&EdnTag> {
  loop {
    match &expr.kind {
      PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => expr = body,
      PerceusExprKind::Literal(TypedLiteral::Tag(tag)) => return Some(tag),
      _ => return None,
    }
  }
}

pub(super) fn resolve_struct_field_eff_type(
  target_ty: &CalcitTypeAnnotation,
  field_name: &str,
  field_index: Option<usize>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(expanded) = unwrap_schema_alias(target_ty) {
    return resolve_struct_field_eff_type(expanded.as_ref(), field_name, field_index);
  }
  let tmpl = if let Some(def) = target_ty.resolve_to_struct() {
    StructTemplate::from_def(&def, None)
  } else if let CalcitTypeAnnotation::TypeRef(name, _) = target_ty {
    let stripped = name.trim_start_matches('\'').trim_start_matches(':');
    StructTemplate::builtin_core_struct(stripped)?
  } else {
    return None;
  };
  let applied = extract_applied_type_args(target_ty);
  let field_spec = field_index
    .and_then(|idx| tmpl.fields.get(idx))
    .filter(|f| f.tag.ref_str() == field_name)
    .or_else(|| tmpl.fields.iter().find(|f| f.tag.ref_str() == field_name))?;
  if tmpl.generics.is_empty() || applied.is_empty() {
    Some(field_spec.ty.clone())
  } else {
    let mut bindings = HashMap::new();
    for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
      bindings.insert(g.clone(), arg.clone());
    }
    Some(field_spec.ty.substitute_type_vars(&bindings))
  }
}

/// Refine an expression's effective type using scoped local type evidence when
/// `expr.ty` (produced by `TypedIR` lowering) still contains an incomplete slot
/// (`Never`, `TypeVar`, or `Dynamic`) — e.g. across `Let`/`Match`/`If`/`Lambda`
/// bindings, container literals, or `DynTrait`/field/map-key projections.
/// Core function, method, and proc return types are already resolved in `TypedIR`.
pub(crate) fn resolve_effective_expr_type(expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) -> Arc<CalcitTypeAnnotation> {
  if let PerceusExprKind::Local { sym, idx } = &expr.kind {
    let key = PerceusLocal::new(sym.clone(), *idx);
    if let Some(bound) = local_types.get(&key).and_then(|stack| stack.last()) {
      return merge_type_evidence(&expr.ty, bound);
    }
  }
  if !contains_incomplete_type_slot(expr.ty.as_ref()) {
    return expr.ty.clone();
  }
  let synthesized = match &expr.kind {
    PerceusExprKind::Local { sym, idx } => {
      let key = PerceusLocal::new(sym.clone(), *idx);
      local_types
        .get(&key)
        .and_then(|stack| stack.last().cloned())
        .unwrap_or_else(|| expr.ty.clone())
    }
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      resolve_effective_expr_type(body, local_types)
    }
    PerceusExprKind::Let { binding, init, body } => {
      let init_ty = resolve_effective_expr_type(init, local_types);
      let bind_ty = merge_type_evidence(&binding.ty, &init_ty);
      let local_key = binding.local();
      local_types.entry(local_key.clone()).or_default().push(bind_ty);
      let tail_ty = body
        .last()
        .map(|tail| resolve_effective_expr_type(tail, local_types))
        .unwrap_or_else(|| expr.ty.clone());
      if let Some(stack) = local_types.get_mut(&local_key) {
        stack.pop();
      }
      tail_ty
    }
    PerceusExprKind::Do(body) => body
      .last()
      .map(|tail| resolve_effective_expr_type(tail, local_types))
      .unwrap_or_else(|| expr.ty.clone()),
    PerceusExprKind::If {
      then_branch, else_branch, ..
    } => {
      let t_ty = resolve_effective_expr_type(then_branch, local_types);
      let e_ty = resolve_effective_expr_type(else_branch, local_types);
      merge_type_evidence(&t_ty, &e_ty)
    }
    PerceusExprKind::Match { scrutinee, enum_def, arms } => {
      let scrut_ty = resolve_effective_expr_type(scrutinee, local_types);
      let mut acc = expr.ty.clone();
      for arm in arms {
        let mut bound_keys = Vec::new();
        if let PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } = &arm.pattern
        {
          for (j, b) in bindings.iter().enumerate() {
            let b_eff = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_ty.as_ref(), tag, *variant_index, j)
              .map(|inst| merge_type_evidence(&b.ty, &inst))
              .unwrap_or_else(|| b.ty.clone());
            let key = b.local();
            local_types.entry(key.clone()).or_default().push(b_eff);
            bound_keys.push(key);
          }
        }
        let arm_ty = resolve_effective_expr_type(&arm.body, local_types);
        for key in bound_keys {
          if let Some(stack) = local_types.get_mut(&key) {
            stack.pop();
          }
        }
        acc = merge_type_evidence(&acc, &arm_ty);
      }
      acc
    }
    PerceusExprKind::ListLiteral { elem_ty, elements } => {
      let mut elem_acc = elem_ty.clone();
      for e in elements {
        let e_ty = resolve_effective_expr_type(e, local_types);
        elem_acc = merge_type_evidence(&elem_acc, &e_ty);
      }
      Arc::new(CalcitTypeAnnotation::List(elem_acc))
    }
    PerceusExprKind::SetLiteral { elem_ty, elements } => {
      let mut elem_acc = elem_ty.clone();
      for e in elements {
        let e_ty = resolve_effective_expr_type(e, local_types);
        elem_acc = merge_type_evidence(&elem_acc, &e_ty);
      }
      Arc::new(CalcitTypeAnnotation::Set(elem_acc))
    }
    PerceusExprKind::MapLiteral { key_ty, val_ty, entries } => {
      let mut k_acc = key_ty.clone();
      let mut v_acc = val_ty.clone();
      for (k, v) in entries {
        let k_eff = resolve_effective_expr_type(k, local_types);
        let v_eff = resolve_effective_expr_type(v, local_types);
        k_acc = merge_type_evidence(&k_acc, &k_eff);
        v_acc = merge_type_evidence(&v_acc, &v_eff);
      }
      Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
    }
    PerceusExprKind::CallDynamic { callee, args } => {
      if args.len() == 1
        && let Some(tag) = extract_literal_tag(callee)
      {
        let target_eff = resolve_effective_expr_type(&args[0], local_types);
        if let Some(ft) = resolve_struct_field_eff_type(target_eff.as_ref(), tag.ref_str(), None) {
          return ft;
        }
        if let Some((_, vt)) = extract_map_kv_types(target_eff.as_ref()) {
          return Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![vt])));
        }
      }
      resolve_effective_expr_type(callee, local_types)
        .resolve_to_fn()
        .map(|sig| sig.return_type.clone())
        .unwrap_or_else(|| expr.ty.clone())
    }
    PerceusExprKind::Lambda { captures, func } => {
      let mut inner_locals = LocalEffTypeMap::new();
      for p in &func.params {
        inner_locals.entry(p.local()).or_default().push(p.ty.clone());
      }
      for cap in captures {
        let cap_eff = local_types
          .get(&cap.local())
          .and_then(|s| s.last().cloned())
          .map(|outer| merge_type_evidence(&cap.ty, &outer))
          .unwrap_or_else(|| cap.ty.clone());
        inner_locals.entry(cap.local()).or_default().push(cap_eff);
      }
      let body_ret = func
        .body
        .last()
        .map(|tail| resolve_effective_expr_type(tail, &mut inner_locals))
        .unwrap_or_else(|| func.return_ty.clone());
      let ret_eff = merge_type_evidence(&func.return_ty, &body_ret);
      if let Some(sig) = expr.ty.resolve_to_fn() {
        let mut cloned = sig.as_ref().clone();
        cloned.return_type = merge_type_evidence(&cloned.return_type, &ret_eff);
        Arc::new(CalcitTypeAnnotation::Fn(Arc::new(cloned)))
      } else {
        expr.ty.clone()
      }
    }
    PerceusExprKind::CallMethod { receiver, method, args } => {
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      if let CalcitTypeAnnotation::DynTrait(trait_def) = recv_eff.as_ref()
        && let Some(sig) = find_trait_method_sig_raw(trait_def, clean)
      {
        sig.return_type.clone()
      } else if args.is_empty()
        && let Some(ft) = resolve_struct_field_eff_type(recv_eff.as_ref(), clean, None)
      {
        ft
      } else if args.is_empty()
        && let Some((_, vt)) = extract_map_kv_types(recv_eff.as_ref())
      {
        Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![vt])))
      } else {
        expr.ty.clone()
      }
    }
    PerceusExprKind::StructFieldGet {
      target,
      field,
      field_index,
    } => {
      let target_eff = resolve_effective_expr_type(target, local_types);
      resolve_struct_field_eff_type(target_eff.as_ref(), field.ref_str(), *field_index).unwrap_or_else(|| expr.ty.clone())
    }
    PerceusExprKind::TraitCall {
      trait_def,
      method,
      receiver,
      ..
    } => {
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      let clean = method.ref_str().trim_start_matches('.').trim_start_matches(':');
      if let Some(td) = trait_def.as_deref()
        && let Some(sig) = find_trait_method_sig_raw(td, clean)
      {
        let mut self_sub = HashMap::new();
        self_sub.insert(Arc::from("Self"), recv_eff);
        sig.return_type.substitute_type_vars(&self_sub)
      } else {
        expr.ty.clone()
      }
    }
    PerceusExprKind::ResetRef { target, value } => {
      let val_eff = resolve_effective_expr_type(value, local_types);
      if let Some(ref_inner) = extract_ref_payload_type(resolve_effective_expr_type(target, local_types).as_ref()) {
        merge_type_evidence(&ref_inner, &val_eff)
      } else {
        val_eff
      }
    }
    _ => expr.ty.clone(),
  };
  merge_type_evidence(&expr.ty, &synthesized)
}

pub(super) fn slot_sig_token(vt: ValType, own: RcOwnershipClass) -> &'static str {
  match (vt, own.is_heap_managed()) {
    (ValType::F64, false) => "f64s",
    (ValType::F64, true) => "f64h",
    (_, false) => "i32s",
    (_, true) => "i32h",
  }
}

pub(super) type StructFieldOverrides<'a> = &'a [(EdnTag, ValType, RcOwnershipClass)];
pub(super) type EnumVariantOverride<'a> = (&'a EdnTag, Option<usize>, &'a [(ValType, RcOwnershipClass)]);

#[derive(Clone, Debug)]
pub(super) struct ImplMethodFnEntry {
  pub(super) owner: String,
  pub(super) func: PerceusFn,
  pub(super) param_types: Vec<ValType>,
  pub(super) ret_type: ValType,
}

#[derive(Clone, Debug)]
pub(super) enum ImplMethodTarget {
  ImplFn(usize),
  UserFn(String, String),
}

#[derive(Clone, Debug)]
pub(super) struct DynVtableEntry {
  pub(super) concrete_key: String,
  pub(super) concrete_ty: Arc<CalcitTypeAnnotation>,
}

pub(super) fn find_trait_method_sig_raw(trait_def: &CalcitTrait, clean_method: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
  for (m_tag, m_ty) in trait_def.methods.iter().zip(trait_def.method_types.iter()) {
    if m_tag.ref_str().trim_start_matches('.').trim_start_matches(':') == clean_method {
      return m_ty.resolve_to_fn();
    }
  }
  for req in trait_def.requires.iter() {
    if let Some(sig) = find_trait_method_sig_raw(req, clean_method) {
      return Some(sig);
    }
  }
  None
}

#[derive(Clone, Debug)]
pub(super) struct TraitMethodSlot {
  pub(super) declaring_trait: Arc<CalcitTrait>,
  pub(super) declaring_trait_key: String,
  pub(super) method_name: String,
  pub(super) method_sig: Arc<CalcitFnTypeAnnotation>,
}

#[derive(Clone, Debug)]
pub(super) struct DynTraitInfo {
  pub(super) trait_key: String,
  pub(super) methods: Vec<TraitMethodSlot>,
  pub(super) vtables: Vec<DynVtableEntry>,
  pub(super) vtable_by_type: HashMap<String, u32>,
  pub(super) table_base: u32,
}

#[derive(Clone, Debug)]
pub(super) struct DynVtableTrampoline {
  pub(super) table_idx: u32,
  pub(super) trait_key: String,
  pub(super) declaring_trait_key: String,
  pub(super) method_name: String,
  pub(super) method_sig: Arc<CalcitFnTypeAnnotation>,
  pub(super) concrete_key: String,
  pub(super) concrete_ty: Arc<CalcitTypeAnnotation>,
}

#[derive(Clone, Debug)]
pub(super) struct GlobalRefEntry {
  pub(super) ns: String,
  pub(super) def_name: String,
  pub(super) init: PerceusExpr,
  pub(super) value_ty: Arc<CalcitTypeAnnotation>,
  pub(super) val_wasm_ty: ValType,
  pub(super) is_heap: bool,
  pub(super) cell_offset: i32,
}

#[derive(Default)]
pub(crate) struct TypeRegistry {
  pub(super) next_desc_id: i32,
  pub(super) next_table_idx: u32,
  pub(crate) named_structs: HashMap<String, Arc<CalcitStructDef>>,
  pub(super) struct_namespaces: HashMap<String, String>,
  pub(crate) named_enums: HashMap<String, Arc<CalcitEnumDef>>,
  pub(super) enum_namespaces: HashMap<String, String>,
  pub(super) named_traits: HashMap<String, Arc<CalcitTrait>>,
  pub(super) trait_namespaces: HashMap<String, String>,
  pub(super) collected_nominal_keys: HashSet<String>,
  pub(super) known_user_fns: HashSet<(String, String)>,
  pub(super) consts: HashMap<(String, String), PerceusExpr>,
  pub(super) global_refs: Vec<GlobalRefEntry>,
  pub(super) global_ref_by_key: HashMap<(String, String), usize>,
  pub(super) global_ref_base: i32,
  pub(super) struct_keys: BTreeMap<String, usize>,
  pub(super) structs: Vec<StructLayout>,
  pub(super) enum_keys: BTreeMap<String, usize>,
  pub(super) enums: Vec<EnumLayout>,
  pub(super) closure_keys: BTreeMap<String, usize>,
  pub(super) closures: Vec<ClosureLayout>,
  pub(super) lambda_by_ptr: HashMap<usize, usize>,
  pub(super) lambdas: Vec<LambdaEntry>,
  pub(super) global_wrapper_by_target: BTreeMap<(String, String), usize>,
  pub(super) global_fn_wrappers: Vec<GlobalFnWrapper>,
  pub(super) impl_method_fns: Vec<ImplMethodFnEntry>,
  pub(super) impl_methods_by_type_trait: HashMap<(String, String, String), ImplMethodTarget>,
  pub(super) impl_methods_by_type_name: HashMap<(String, String), ImplMethodTarget>,
  pub(super) dyn_traits: BTreeMap<String, DynTraitInfo>,
  pub(super) dyn_trampolines: Vec<DynVtableTrampoline>,
  pub(crate) any_type_ids: BTreeMap<String, i32>,
  pub(super) boxed_any_types: BTreeMap<i32, Arc<CalcitTypeAnnotation>>,
  pub(super) struct_def_ids: BTreeMap<String, i32>,
  pub(super) enum_def_ids: BTreeMap<String, i32>,
  pub(crate) tag_ids: BTreeMap<String, i32>,
  pub(crate) rodata: Vec<u8>,
  pub(super) string_pool: HashMap<Vec<u8>, (i32, i32)>,
  pub(crate) uses_heap_list: bool,
  pub(crate) uses_heap_set: bool,
  pub(crate) uses_heap_map: bool,
  pub(super) uses_heap_ref: bool,
  pub(super) uses_any_box: bool,
  pub(super) uses_dyn_box: bool,
  pub(super) uses_anon_enum: bool,
  pub(super) uses_buf_list: bool,
  pub(super) uses_type_of: bool,
  pub(super) uses_stdio_line: bool,
  pub(crate) uses_buffer_to_utf8: bool,
  pub(crate) uses_str_format: bool,
}

pub(super) fn is_anonymous_enum_type_or_def(enum_def: Option<&Arc<CalcitEnumDef>>, ty: &CalcitTypeAnnotation) -> bool {
  if let Some(d) = enum_def
    && d.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum")
  {
    return true;
  }
  if let Some(d) = ty.resolve_to_enum()
    && d.definition_ref().map(|r| r.as_ref()) == Some("calcit.core/AnonymousEnum")
  {
    return true;
  }
  false
}

pub(super) fn fnv1a_hash_str(s: &str) -> i32 {
  let mut h: u32 = 0x811C_9DC5;
  for &b in s.as_bytes() {
    h ^= u32::from(b);
    h = h.wrapping_mul(0x0100_0193);
  }
  h as i32
}

impl TypeRegistry {
  pub(super) fn alloc_desc_id(&mut self) -> i32 {
    if self.next_desc_id < FIRST_NOMINAL_DESC_ID {
      self.next_desc_id = FIRST_NOMINAL_DESC_ID;
    } else {
      self.next_desc_id += 1;
    }
    self.next_desc_id
  }

  pub(crate) fn intern_tag(&mut self, tag: &EdnTag) -> i32 {
    let key = tag.ref_str().to_owned();
    if let Some(&id) = self.tag_ids.get(&key) {
      return id;
    }
    let id = (self.tag_ids.len() + 1) as i32;
    self.tag_ids.insert(key, id);
    id
  }

  pub(crate) fn intern_string(&mut self, bytes: &[u8]) -> (i32, i32) {
    if let Some(&loc) = self.string_pool.get(bytes) {
      return loc;
    }
    let byte_len = bytes.len() as i32;
    if byte_len == 0 {
      let loc = (HEAP_BASE, 0);
      self.string_pool.insert(Vec::new(), loc);
      return loc;
    }
    let src_addr = HEAP_BASE + (self.rodata.len() as i32);
    self.rodata.extend_from_slice(bytes);
    let loc = (src_addr, byte_len);
    self.string_pool.insert(bytes.to_vec(), loc);
    loc
  }

  pub(crate) fn lookup_string(&self, bytes: &[u8]) -> (i32, i32) {
    if bytes.is_empty() {
      return (HEAP_BASE, 0);
    }
    self.string_pool.get(bytes).copied().unwrap_or((HEAP_BASE, 0))
  }

  pub(super) fn intern_struct_def_id(&mut self, base_key: &str) -> i32 {
    if let Some(&id) = self.struct_def_ids.get(base_key) {
      return id;
    }
    let id = (self.struct_def_ids.len() + 1) as i32;
    self.struct_def_ids.insert(base_key.to_owned(), id);
    id
  }

  pub(super) fn intern_enum_def_id(&mut self, base_key: &str) -> i32 {
    if let Some(&id) = self.enum_def_ids.get(base_key) {
      return id;
    }
    let id = (self.enum_def_ids.len() + 1) as i32;
    self.enum_def_ids.insert(base_key.to_owned(), id);
    id
  }

  pub(crate) fn resolve_struct_template(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
  ) -> Option<StructTemplate> {
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.resolve_struct_template(struct_def, expanded.as_ref());
    }
    if let CalcitTypeAnnotation::Tuple(items) = ty
      && CalcitTypeAnnotation::homogeneous_tuple_item(items).is_none()
    {
      let fields = items
        .iter()
        .enumerate()
        .map(|(i, it)| StructFieldTemplate {
          tag: EdnTag::new(format!("t{i}")),
          ty: it.clone(),
        })
        .collect();
      return Some(StructTemplate {
        base_key: "calcit.core/Tuple".to_owned(),
        generics: Vec::new(),
        fields,
      });
    }
    if let Some(def) = struct_def {
      let ns = self.struct_namespaces.get(def.name.ref_str()).map(String::as_str);
      return Some(StructTemplate::from_def(def, ns));
    }
    if let Some(def) = ty.resolve_to_struct() {
      let ns = self.struct_namespaces.get(def.name.ref_str()).map(String::as_str);
      return Some(StructTemplate::from_def(&def, ns));
    }
    match ty {
      CalcitTypeAnnotation::StructDef(def) => {
        let ns = self.struct_namespaces.get(def.name.ref_str()).map(String::as_str);
        Some(StructTemplate::from_def(def, ns))
      }
      CalcitTypeAnnotation::TypeRef(name, _) => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some(def) = self.named_structs.get(stripped) {
          let ns = stripped
            .split_once('/')
            .map(|(n, _)| n)
            .or_else(|| self.struct_namespaces.get(def.name.ref_str()).map(String::as_str));
          return Some(StructTemplate::from_def(def, ns));
        }
        if let Some((_, short)) = stripped.rsplit_once('/')
          && let Some(def) = self.named_structs.get(short)
        {
          let ns = self.struct_namespaces.get(short).map(String::as_str);
          return Some(StructTemplate::from_def(def, ns));
        }
        StructTemplate::builtin_core_struct(stripped)
      }
      CalcitTypeAnnotation::TypeSlot(slot) => {
        resolve_type_slot(slot.as_ref()).and_then(|resolved| self.resolve_struct_template(None, resolved.as_ref()))
      }
      _ => None,
    }
  }

  pub(crate) fn resolve_enum_template(&self, enum_def: Option<&Arc<CalcitEnumDef>>, ty: &CalcitTypeAnnotation) -> Option<EnumTemplate> {
    if is_anonymous_enum_type_or_def(enum_def, ty) {
      return None;
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.resolve_enum_template(enum_def, expanded.as_ref());
    }
    if let Some(def) = enum_def {
      let ns = self.enum_namespaces.get(def.name().ref_str()).map(String::as_str);
      return Some(EnumTemplate::from_def(def, ns));
    }
    if let Some(def) = ty.resolve_to_enum() {
      let ns = self.enum_namespaces.get(def.name().ref_str()).map(String::as_str);
      return Some(EnumTemplate::from_def(&def, ns));
    }
    match ty {
      CalcitTypeAnnotation::TypeRef(name, _) => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some(def) = self.named_enums.get(stripped) {
          let ns = stripped
            .split_once('/')
            .map(|(n, _)| n)
            .or_else(|| self.enum_namespaces.get(def.name().ref_str()).map(String::as_str));
          return Some(EnumTemplate::from_def(def, ns));
        }
        if let Some((_, short)) = stripped.rsplit_once('/')
          && let Some(def) = self.named_enums.get(short)
        {
          let ns = self.enum_namespaces.get(short).map(String::as_str);
          return Some(EnumTemplate::from_def(def, ns));
        }
        EnumTemplate::builtin_core_enum(stripped)
      }
      CalcitTypeAnnotation::TypeSlot(slot) => {
        resolve_type_slot(slot.as_ref()).and_then(|resolved| self.resolve_enum_template(None, resolved.as_ref()))
      }
      _ => None,
    }
  }

  pub(super) fn compute_struct_spec(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<(String, String, Vec<StructFieldLayout>)> {
    let tmpl = self.resolve_struct_template(struct_def, ty)?;
    let applied_args = extract_applied_type_args(ty);
    let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for (g, arg) in tmpl.generics.iter().zip(applied_args.iter()) {
      bindings.insert(g.clone(), arg.clone());
    }
    let mut fields: Vec<StructFieldLayout> = tmpl
      .fields
      .iter()
      .map(|f| {
        let inst = if bindings.is_empty() {
          f.ty.clone()
        } else {
          f.ty.substitute_type_vars(&bindings)
        };
        let vt = wasm_val_type(inst.as_ref());
        let own = classify_ownership(inst.as_ref());
        StructFieldLayout {
          tag: f.tag.clone(),
          ty: inst,
          val_type: vt,
          ownership: own,
        }
      })
      .collect();
    if let Some(ov_list) = overrides {
      for (tag, vt, own) in ov_list {
        if let Some(slot) = fields.iter_mut().find(|f| &f.tag == tag) {
          slot.val_type = *vt;
          slot.ownership = *own;
        }
      }
    }
    let field_sigs: Vec<String> = fields
      .iter()
      .map(|f| format!("{}({})", f.tag.ref_str(), slot_sig_token(f.val_type, f.ownership)))
      .collect();
    let key = format!("struct:{}:{}", tmpl.base_key, field_sigs.join(","));
    Some((key, tmpl.base_key, fields))
  }

  pub(super) fn compute_enum_spec(
    &self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<(String, String, Vec<EnumVariantLayout>)> {
    let tmpl = self.resolve_enum_template(enum_def, ty)?;
    let applied_args = extract_applied_type_args(ty);
    let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for (g, arg) in tmpl.generics.iter().zip(applied_args.iter()) {
      bindings.insert(g.clone(), arg.clone());
    }
    let mut variants: Vec<EnumVariantLayout> = tmpl
      .variants
      .iter()
      .map(|v| {
        let mut payload_types = Vec::with_capacity(v.payload_types.len());
        let mut payloads = Vec::with_capacity(v.payload_types.len());
        for pt in &v.payload_types {
          let inst = if bindings.is_empty() {
            pt.clone()
          } else {
            pt.substitute_type_vars(&bindings)
          };
          payloads.push((wasm_val_type(inst.as_ref()), classify_ownership(inst.as_ref())));
          payload_types.push(inst);
        }
        EnumVariantLayout {
          tag: v.tag.clone(),
          payload_types,
          payloads,
        }
      })
      .collect();
    if let Some((ov_tag, ov_hint, ov_payloads)) = variant_override {
      let target_idx = ov_hint
        .filter(|&idx| variants.get(idx).is_some_and(|v| &v.tag == ov_tag))
        .or_else(|| variants.iter().position(|v| &v.tag == ov_tag));
      if let Some(idx) = target_idx
        && variants[idx].payloads.len() == ov_payloads.len()
      {
        for (j, ov_slot) in ov_payloads.iter().enumerate() {
          if !matches!(variants[idx].payload_types[j].as_ref(), CalcitTypeAnnotation::Nullable(_, _)) {
            variants[idx].payloads[j] = *ov_slot;
          }
        }
      }
    }
    let var_sigs: Vec<String> = variants
      .iter()
      .map(|v| {
        let p_sigs: Vec<&str> = v
          .payloads
          .iter()
          .enumerate()
          .map(|(i, &(vt, own))| {
            if v
              .payload_types
              .get(i)
              .is_some_and(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Nullable(_, _)))
            {
              "nullable"
            } else if vt == ValType::I32 && !own.is_heap_managed() {
              fn scalar_i32_sig(ty: &CalcitTypeAnnotation) -> &'static str {
                if let CalcitTypeAnnotation::TypeSlot(slot) = ty
                  && let Some(resolved) = resolve_type_slot(slot.as_ref())
                {
                  return scalar_i32_sig(resolved.as_ref());
                }
                if let Some(expanded) = unwrap_schema_alias(ty) {
                  return scalar_i32_sig(expanded.as_ref());
                }
                match ty {
                  CalcitTypeAnnotation::Bool => "bool",
                  CalcitTypeAnnotation::Tag => "tag",
                  CalcitTypeAnnotation::Nil => "nil",
                  CalcitTypeAnnotation::Unit => "unit",
                  CalcitTypeAnnotation::Never => "never",
                  CalcitTypeAnnotation::StructDef(_) => "sdef",
                  CalcitTypeAnnotation::Custom(c)
                    if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "struct-def") =>
                  {
                    "sdef"
                  }
                  CalcitTypeAnnotation::EnumDef(_) => "edef",
                  CalcitTypeAnnotation::Custom(c)
                    if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "enum-def") =>
                  {
                    "edef"
                  }
                  _ => "i32s",
                }
              }
              v.payload_types.get(i).map(|t| scalar_i32_sig(t.as_ref())).unwrap_or("i32s")
            } else {
              slot_sig_token(vt, own)
            }
          })
          .collect();
        format!("{}({})", v.tag.ref_str(), p_sigs.join("+"))
      })
      .collect();
    let key = format!("enum:{}:{}", tmpl.base_key, var_sigs.join(","));
    Some((key, tmpl.base_key, variants))
  }

  pub(crate) fn has_func_table(&self) -> bool {
    self.next_table_idx > 0
  }

  pub(crate) fn register_struct_spec(
    &mut self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<usize> {
    let (key, base_key, fields) = self.compute_struct_spec(struct_def, ty, overrides)?;
    if let Some(&idx) = self.struct_keys.get(&key) {
      return Some(idx);
    }
    let short_name = base_key.rsplit_once('/').map(|(_, s)| s).unwrap_or(base_key.as_str());
    let short_name_tag_id = self.intern_tag(&EdnTag::new(short_name));
    let struct_def_id = self.intern_struct_def_id(&base_key);
    let field_tag_ids: Vec<i32> = fields.iter().map(|f| self.intern_tag(&f.tag)).collect();
    let desc_id = self.alloc_desc_id();
    let header_bytes = if base_key == "calcit.core/Tuple" { 16 } else { 8 };
    let total_bytes = (header_bytes + (fields.len() as i32) * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);
    let idx = self.structs.len();
    self.structs.push(StructLayout {
      desc_id,
      base_key,
      short_name_tag_id,
      struct_def_id,
      field_tag_ids,
      fields,
      total_bytes,
      kind_and_size,
    });
    self.struct_keys.insert(key, idx);
    Some(idx)
  }

  pub(crate) fn register_enum_spec(
    &mut self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<usize> {
    let (key, base_key, variants) = self.compute_enum_spec(enum_def, ty, variant_override)?;
    if let Some(&idx) = self.enum_keys.get(&key) {
      return Some(idx);
    }
    let desc_id = self.alloc_desc_id();
    let enum_def_id = self.intern_enum_def_id(&base_key);
    let max_arity = variants.iter().map(|v| v.payloads.len()).max().unwrap_or(0);
    let total_bytes = (16 + (max_arity as i32) * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);
    let idx = self.enums.len();
    self.enums.push(EnumLayout {
      desc_id,
      enum_def_id,
      base_key,
      variants,
      total_bytes,
      kind_and_size,
    });
    self.enum_keys.insert(key, idx);
    Some(idx)
  }

  pub(crate) fn lookup_struct_spec(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<&StructLayout> {
    let (key, _, _) = self.compute_struct_spec(struct_def, ty, overrides)?;
    self.struct_keys.get(&key).map(|&idx| &self.structs[idx])
  }

  pub(crate) fn lookup_enum_spec(
    &self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<&EnumLayout> {
    let (key, _, _) = self.compute_enum_spec(enum_def, ty, variant_override)?;
    self.enum_keys.get(&key).map(|&idx| &self.enums[idx])
  }

  pub(super) fn register_closure_spec(&mut self, captures: &[(ValType, RcOwnershipClass)]) -> usize {
    let cap_sigs: Vec<&str> = captures.iter().map(|&(vt, own)| slot_sig_token(vt, own)).collect();
    let key = format!("closure:{}", cap_sigs.join(","));
    if let Some(&idx) = self.closure_keys.get(&key) {
      return idx;
    }
    let has_heap = captures.iter().any(|(_, own)| own.is_heap_managed());
    let desc_id = if has_heap { self.alloc_desc_id() } else { DESC_CLOSURE_SCALAR };
    let total_bytes = (16 + (captures.len() as i32) * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);
    let idx = self.closures.len();
    self.closures.push(ClosureLayout {
      desc_id,
      captures: captures.to_vec(),
      total_bytes,
      kind_and_size,
    });
    self.closure_keys.insert(key, idx);
    idx
  }

  pub(super) fn register_global_fn_wrapper(&mut self, ns: &str, def_name: &str) -> Option<u32> {
    let key = (ns.to_owned(), def_name.to_owned());
    if !self.known_user_fns.contains(&key) {
      return None;
    }
    if let Some(&idx) = self.global_wrapper_by_target.get(&key) {
      return Some(self.global_fn_wrappers[idx].table_idx);
    }
    let table_idx = self.next_table_idx;
    self.next_table_idx += 1;
    let idx = self.global_fn_wrappers.len();
    self.global_fn_wrappers.push(GlobalFnWrapper {
      target_ns: ns.to_owned(),
      target_def: def_name.to_owned(),
      table_idx,
    });
    self.global_wrapper_by_target.insert(key, idx);
    Some(table_idx)
  }

  pub(super) fn trait_canonical_key(&self, trait_def: &CalcitTrait) -> String {
    if let Some(def_ref) = trait_def.definition_ref.as_deref() {
      return def_ref.trim_start_matches('\'').to_owned();
    }
    let raw = trait_def.name.ref_str().trim_start_matches(':').trim_start_matches('\'');
    if raw.contains('/') {
      return raw.to_owned();
    }
    if let Some(ns) = self.trait_namespaces.get(raw) {
      return format!("{ns}/{raw}");
    }
    raw.to_owned()
  }

  pub(crate) fn monomorphized_type_key(&self, ty: &CalcitTypeAnnotation, depth: usize) -> Option<String> {
    if depth > 32 {
      return None;
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.monomorphized_type_key(expanded.as_ref(), depth + 1);
    }
    if let CalcitTypeAnnotation::TypeSlot(slot) = ty {
      return resolve_type_slot(slot.as_ref()).and_then(|resolved| self.monomorphized_type_key(resolved.as_ref(), depth + 1));
    }
    match ty {
      CalcitTypeAnnotation::Never => Some("never".to_owned()),
      CalcitTypeAnnotation::Nil => Some("nil".to_owned()),
      CalcitTypeAnnotation::Unit => Some("unit".to_owned()),
      CalcitTypeAnnotation::Bool => Some("bool".to_owned()),
      CalcitTypeAnnotation::Number => Some("number".to_owned()),
      CalcitTypeAnnotation::Numeric(kind) => Some(format!("numeric:{}", kind.tag_name())),
      CalcitTypeAnnotation::String => Some("string".to_owned()),
      CalcitTypeAnnotation::Symbol => Some("symbol".to_owned()),
      CalcitTypeAnnotation::Tag => Some("tag".to_owned()),
      CalcitTypeAnnotation::Buffer => Some("buffer".to_owned()),
      CalcitTypeAnnotation::BufList => Some("buf-list".to_owned()),
      CalcitTypeAnnotation::CirruQuote => Some("cirru-quote".to_owned()),
      CalcitTypeAnnotation::EnumDef(_) => Some("enum-def".to_owned()),
      CalcitTypeAnnotation::StructDef(_) => Some("struct-def".to_owned()),
      CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
        calcit_core::Calcit::Tag(t) => Some(format!("custom-tag:{}", t.ref_str())),
        _ => None,
      },
      CalcitTypeAnnotation::Any => Some("any".to_owned()),
      CalcitTypeAnnotation::List(elem) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("list<{inner}>"))
      }
      CalcitTypeAnnotation::Set(elem) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("set<{inner}>"))
      }
      CalcitTypeAnnotation::Map(k, v) => {
        let k_key = self.monomorphized_type_key(k.as_ref(), depth + 1)?;
        let v_key = self.monomorphized_type_key(v.as_ref(), depth + 1)?;
        Some(format!("map<{k_key},{v_key}>"))
      }
      CalcitTypeAnnotation::Tuple(items) => {
        let mut parts = Vec::with_capacity(items.len());
        for item in items.iter() {
          parts.push(self.monomorphized_type_key(item.as_ref(), depth + 1)?);
        }
        Some(format!("tuple<{}>", parts.join(",")))
      }
      CalcitTypeAnnotation::Ref(elem, _) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("ref<{inner}>"))
      }
      CalcitTypeAnnotation::Nullable(elem, _) => {
        let inner = self.monomorphized_type_key(elem.as_ref(), depth + 1)?;
        Some(format!("nullable<{inner}>"))
      }
      CalcitTypeAnnotation::DynTrait(trait_def) => Some(format!("dyn:{}", self.trait_canonical_key(trait_def))),
      CalcitTypeAnnotation::Fn(sig) if sig.generics.is_empty() && sig.cases.is_empty() => {
        let kind_tag = match sig.fn_kind {
          calcit_core::calcit::SchemaKind::Fn => "fn",
          calcit_core::calcit::SchemaKind::Macro => "macro",
        };
        let mut params = Vec::with_capacity(sig.arg_types.len());
        for arg in &sig.arg_types {
          params.push(self.monomorphized_type_key(arg.as_ref(), depth + 1)?);
        }
        let rest_part = match &sig.rest_type {
          Some(rest_ty) => format!("&{}", self.monomorphized_type_key(rest_ty.as_ref(), depth + 1)?),
          None => String::new(),
        };
        let arity_part = match &sig.runtime_arity {
          Some(arity) => match arity.max {
            Some(max) => format!("@{}..={max}", arity.min),
            None => format!("@{}..", arity.min),
          },
          None => String::new(),
        };
        let mut feats: Vec<&str> = sig.features.iter().map(EdnTag::ref_str).collect();
        feats.sort_unstable();
        let feat_part = if feats.is_empty() {
          String::new()
        } else {
          format!("{{{}}}", feats.join(","))
        };
        let ret = self.monomorphized_type_key(sig.return_type.as_ref(), depth + 1)?;
        Some(format!(
          "{kind_tag}<({};{rest_part}){arity_part}{feat_part}->{ret}>",
          params.join(",")
        ))
      }
      _ => {
        if let Some(tmpl) = self.resolve_struct_template(None, ty) {
          let applied = extract_applied_type_args(ty);
          if applied.len() != tmpl.generics.len() {
            return None;
          }
          let mut encoded = Vec::with_capacity(applied.len());
          for arg in &applied {
            encoded.push(self.monomorphized_type_key(arg.as_ref(), depth + 1)?);
          }
          return Some(format!("struct:{}[{}]", tmpl.base_key, encoded.join(",")));
        }
        if let Some(tmpl) = self.resolve_enum_template(None, ty) {
          let applied = extract_applied_type_args(ty);
          if applied.len() != tmpl.generics.len() {
            return None;
          }
          let mut encoded = Vec::with_capacity(applied.len());
          for arg in &applied {
            encoded.push(self.monomorphized_type_key(arg.as_ref(), depth + 1)?);
          }
          return Some(format!("enum:{}[{}]", tmpl.base_key, encoded.join(",")));
        }
        calcit_core::calcit::canonical_type_key(ty, None).ok()
      }
    }
  }

  pub(super) fn resolve_canonical_any_key(&self, ty: &CalcitTypeAnnotation, precomputed_key: &str) -> Option<String> {
    if ty_contains_fn(ty) {
      if !precomputed_key.is_empty() {
        return Some(precomputed_key.to_owned());
      }
      if let Ok(key) = calcit_core::calcit::canonical_type_key(ty, None) {
        return Some(key);
      }
    }
    if let Some(key) = self.monomorphized_type_key(ty, 0) {
      return Some(key);
    }
    (!precomputed_key.is_empty()).then(|| precomputed_key.to_owned())
  }

  pub(super) fn intern_any_type_id(&mut self, key: String) -> i32 {
    if let Some(&id) = self.any_type_ids.get(&key) {
      return id;
    }
    let id = (self.any_type_ids.len() + 1) as i32;
    self.any_type_ids.insert(key, id);
    id
  }

  pub(super) fn lookup_any_type_id(&self, ty: &CalcitTypeAnnotation, precomputed_key: &str) -> Option<i32> {
    let key = self.resolve_canonical_any_key(ty, precomputed_key)?;
    self.any_type_ids.get(&key).copied()
  }

  #[allow(dead_code)]
  pub(crate) fn lookup_any_id_by_canonical_key(&self, key: &str) -> Option<i32> {
    self.any_type_ids.get(key).copied()
  }

  pub(super) fn resolve_nominal_base_key(&self, ty: &CalcitTypeAnnotation) -> Option<String> {
    if let Some(tmpl) = self.resolve_struct_template(None, ty) {
      return Some(format!("struct:{}", tmpl.base_key));
    }
    if let Some(tmpl) = self.resolve_enum_template(None, ty) {
      return Some(format!("enum:{}", tmpl.base_key));
    }
    None
  }

  pub(super) fn resolve_short_receiver_type_in_ns(&self, ns: &str, type_short: &str) -> Option<Arc<CalcitTypeAnnotation>> {
    match type_short {
      "Number" => return Some(Arc::new(CalcitTypeAnnotation::Number)),
      "String" => return Some(Arc::new(CalcitTypeAnnotation::String)),
      "Bool" => return Some(Arc::new(CalcitTypeAnnotation::Bool)),
      "Tag" => return Some(Arc::new(CalcitTypeAnnotation::Tag)),
      "Nil" => return Some(Arc::new(CalcitTypeAnnotation::Nil)),
      "Unit" => return Some(Arc::new(CalcitTypeAnnotation::Unit)),
      _ => {
        if let Some(num_ty) = calcit_core::calcit::CalcitNumericRefinement::from_name(type_short) {
          return Some(Arc::new(CalcitTypeAnnotation::Numeric(num_ty)));
        }
      }
    }
    let qualified = format!("{ns}/{type_short}");
    if let Some(s) = self.named_structs.get(&qualified) {
      return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
    }
    if let Some(e) = self.named_enums.get(&qualified) {
      return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
    }
    if let Some((target_ns, target_def)) = calcit_core::program::resolve_type_name_in_ns(ns, type_short) {
      let imported_q = format!("{target_ns}/{target_def}");
      if let Some(s) = self.named_structs.get(&imported_q) {
        return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
      }
      if let Some(e) = self.named_enums.get(&imported_q) {
        return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
      }
      let cand = CalcitTypeAnnotation::TypeRef(Arc::from(imported_q.as_str()), Arc::new(Vec::new()));
      if let Some(exp) = unwrap_schema_alias(&cand) {
        return Some(exp);
      }
    }
    if let Some(s) = self.named_structs.get(type_short) {
      return Some(Arc::new(CalcitTypeAnnotation::struct_type(s.clone())));
    }
    if let Some(e) = self.named_enums.get(type_short) {
      return Some(Arc::new(CalcitTypeAnnotation::enum_type(e.clone())));
    }
    let cand = CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(Vec::new()));
    unwrap_schema_alias(&cand)
  }

  pub(super) fn collect_trait_method_slots(
    &self,
    trait_def: &Arc<CalcitTrait>,
    visited_traits: &mut HashSet<String>,
    seen_methods: &mut HashSet<String>,
    out: &mut Vec<TraitMethodSlot>,
  ) {
    let full = self.resolve_full_trait(trait_def);
    let declaring_trait_key = self.trait_canonical_key(full);
    if !visited_traits.insert(declaring_trait_key.clone()) {
      return;
    }
    for (m_tag, m_ty) in full.methods.iter().zip(full.method_types.iter()) {
      let clean = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
      if seen_methods.insert(clean.clone())
        && let Some(sig) = m_ty.resolve_to_fn()
      {
        out.push(TraitMethodSlot {
          declaring_trait: full.clone(),
          declaring_trait_key: declaring_trait_key.clone(),
          method_name: clean,
          method_sig: sig,
        });
      }
    }
    for req in full.requires.iter() {
      self.collect_trait_method_slots(req, visited_traits, seen_methods, out);
    }
  }

  pub(super) fn trait_method_slots(&self, trait_def: &Arc<CalcitTrait>) -> Vec<TraitMethodSlot> {
    let mut visited_traits = HashSet::new();
    let mut seen_methods = HashSet::new();
    let mut out = Vec::new();
    self.collect_trait_method_slots(trait_def, &mut visited_traits, &mut seen_methods, &mut out);
    out
  }

  pub(super) fn lookup_impl_method_for_exact_trait(
    &self,
    type_key: Option<&str>,
    base_key: Option<&str>,
    trait_key: &str,
    clean_method: &str,
  ) -> Option<&ImplMethodTarget> {
    if let Some(tk) = type_key
      && let Some(target) = self
        .impl_methods_by_type_trait
        .get(&(tk.to_owned(), trait_key.to_owned(), clean_method.to_owned()))
    {
      return Some(target);
    }
    if let Some(bk) = base_key
      && let Some(target) = self
        .impl_methods_by_type_trait
        .get(&(bk.to_owned(), trait_key.to_owned(), clean_method.to_owned()))
    {
      return Some(target);
    }
    None
  }

  pub(super) fn lookup_impl_method_target(
    &self,
    recv_ty: &CalcitTypeAnnotation,
    trait_hint: Option<&str>,
    clean_method: &str,
  ) -> Option<&ImplMethodTarget> {
    let type_key = self.monomorphized_type_key(recv_ty, 0);
    let base_key = self.resolve_nominal_base_key(recv_ty);
    if let Some(t_key) = trait_hint {
      if let Some(target) = self.lookup_impl_method_for_exact_trait(type_key.as_deref(), base_key.as_deref(), t_key, clean_method) {
        return Some(target);
      }
      if let Some(trait_arc) = self
        .named_traits
        .get(t_key)
        .or_else(|| t_key.rsplit_once('/').and_then(|(_, short)| self.named_traits.get(short)))
      {
        for slot in self.trait_method_slots(trait_arc) {
          if slot.method_name == clean_method
            && slot.declaring_trait_key != t_key
            && let Some(target) =
              self.lookup_impl_method_for_exact_trait(type_key.as_deref(), base_key.as_deref(), &slot.declaring_trait_key, clean_method)
          {
            return Some(target);
          }
        }
      }
      return None;
    }
    if let Some(tk) = type_key
      && let Some(target) = self.impl_methods_by_type_name.get(&(tk, clean_method.to_owned()))
    {
      return Some(target);
    }
    if let Some(bk) = base_key
      && let Some(target) = self.impl_methods_by_type_name.get(&(bk, clean_method.to_owned()))
    {
      return Some(target);
    }
    None
  }

  pub(super) fn resolve_full_trait<'b>(&'b self, trait_def: &'b Arc<CalcitTrait>) -> &'b Arc<CalcitTrait> {
    if !trait_def.methods.is_empty() || !trait_def.requires.is_empty() {
      return trait_def;
    }
    let key = self.trait_canonical_key(trait_def);
    if let Some(full) = self.named_traits.get(&key) {
      return full;
    }
    if let Some((_, short)) = key.rsplit_once('/')
      && let Some(full) = self.named_traits.get(short)
    {
      return full;
    }
    trait_def
  }

  pub(super) fn register_dyn_box(&mut self, trait_def: &Arc<CalcitTrait>, concrete_ty: &Arc<CalcitTypeAnnotation>) -> Option<u32> {
    let dyn_display = format!("(&dyn {})", trait_def.name);
    self.intern_string(dyn_display.as_bytes());
    let trait_key = self.trait_canonical_key(trait_def);
    if let CalcitTypeAnnotation::DynTrait(inner_trait) = concrete_ty.as_ref()
      && self.trait_canonical_key(inner_trait) == trait_key
    {
      return None;
    }
    let concrete_key = self.monomorphized_type_key(concrete_ty.as_ref(), 0)?;
    let methods = self.trait_method_slots(trait_def);
    let info = self.dyn_traits.entry(trait_key.clone()).or_insert_with(|| DynTraitInfo {
      trait_key,
      methods,
      vtables: Vec::new(),
      vtable_by_type: HashMap::new(),
      table_base: 0,
    });
    if let Some(&vtable_id) = info.vtable_by_type.get(&concrete_key) {
      return Some(vtable_id);
    }
    let vtable_id = info.vtables.len() as u32;
    info.vtables.push(DynVtableEntry {
      concrete_key: concrete_key.clone(),
      concrete_ty: concrete_ty.clone(),
    });
    info.vtable_by_type.insert(concrete_key, vtable_id);
    Some(vtable_id)
  }

  pub(super) fn lookup_dyn_vtable_id(&self, trait_def: &CalcitTrait, concrete_ty: &CalcitTypeAnnotation) -> Option<u32> {
    let trait_key = self.trait_canonical_key(trait_def);
    let concrete_key = self.monomorphized_type_key(concrete_ty, 0)?;
    self
      .dyn_traits
      .get(&trait_key)
      .and_then(|info| info.vtable_by_type.get(&concrete_key).copied())
  }

  pub(super) fn finalize_dyn_vtables(&mut self) {
    let mut trampolines = Vec::new();
    for info in self.dyn_traits.values_mut() {
      let method_count = info.methods.len() as u32;
      let vtable_count = info.vtables.len() as u32;
      info.table_base = self.next_table_idx;
      self.next_table_idx += vtable_count * method_count;
      for (vtable_id, vt_entry) in info.vtables.iter().enumerate() {
        for (slot_idx, slot) in info.methods.iter().enumerate() {
          let _ = &slot.declaring_trait;
          let table_idx = info.table_base + (vtable_id as u32) * method_count + (slot_idx as u32);
          trampolines.push(DynVtableTrampoline {
            table_idx,
            trait_key: info.trait_key.clone(),
            declaring_trait_key: slot.declaring_trait_key.clone(),
            method_name: slot.method_name.clone(),
            method_sig: slot.method_sig.clone(),
            concrete_key: vt_entry.concrete_key.clone(),
            concrete_ty: vt_entry.concrete_ty.clone(),
          });
        }
      }
    }
    self.dyn_trampolines = trampolines;
  }

  pub(crate) fn ensure_scalar_format_strings(&mut self) {
    if self.uses_type_of {
      for t in [
        "number",
        "bool",
        "string",
        "tag",
        "symbol",
        "nil",
        "unit",
        "list",
        "map",
        "set",
        "tuple",
        "struct",
        "enum",
        "fn",
        "ref",
        "buffer",
        "buf-list",
        "any-box",
        "dyn-trait",
      ] {
        self.intern_tag(&EdnTag::new(t));
      }
    }
    if !self.uses_str_format {
      return;
    }
    for lit in [
      "true",
      "false",
      "nil",
      "&unit",
      "(&fn)",
      "(&buffer)",
      "(&any-box)",
      "(&buf-list count=",
      ")",
      "",
      " ",
      "\n",
    ] {
      self.intern_string(lit.as_bytes());
    }
    let tag_names: Vec<String> = self.tag_ids.keys().cloned().collect();
    for name in tag_names {
      self.intern_string(name.as_bytes());
      self.intern_string(format!(":{name}").as_bytes());
    }
  }

  pub(super) fn collect_edn_value(&mut self, edn: &Edn) {
    match edn {
      Edn::Str(s) => {
        self.intern_string(s.as_bytes());
      }
      Edn::Tag(t) => {
        self.intern_tag(t);
      }
      Edn::Symbol(s) => {
        self.intern_string(s.as_bytes());
      }
      Edn::Buffer(b) => {
        self.intern_string(b);
      }
      Edn::List(xs) => {
        for x in &xs.0 {
          self.collect_edn_value(x);
        }
      }
      Edn::Set(xs) => {
        for x in &xs.0 {
          self.collect_edn_value(x);
        }
      }
      Edn::Map(m) => {
        for (k, v) in &m.0 {
          self.collect_edn_value(k);
          self.collect_edn_value(v);
        }
      }
      Edn::Struct(rec) => {
        self.intern_tag(&EdnTag::new(rec.name.as_ref()));
        for (k, v) in &rec.pairs {
          self.intern_tag(k);
          self.collect_edn_value(v);
        }
      }
      Edn::Enum(ev) => {
        self.intern_tag(&EdnTag::new(ev.variant.as_ref()));
        for x in &ev.extra {
          self.collect_edn_value(x);
        }
      }
      _ => {}
    }
  }

  pub(super) fn collect_program(&mut self, program: &PerceusProgram) {
    // Pass 1: index nominal StructDef / EnumDef / TraitDef entries, compilable Function names, and Consts.
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        match &def.kind {
          PerceusDefKind::StructDef(s) => {
            let qualified = format!("{ns}/{def_name}");
            let s_norm = if s.definition_ref.is_some() {
              s.clone()
            } else {
              let mut c = (**s).clone();
              c.definition_ref = Some(Arc::from(qualified.as_str()));
              Arc::new(c)
            };
            self.intern_struct_def_id(&qualified);
            self.named_structs.insert(qualified, s_norm.clone());
            self.named_structs.entry(def_name.to_string()).or_insert_with(|| s_norm.clone());
            self.struct_namespaces.entry(def_name.to_string()).or_insert_with(|| ns.to_string());
          }
          PerceusDefKind::EnumDef(e) => {
            let qualified = format!("{ns}/{def_name}");
            let e_norm = if e.definition_ref().is_some() {
              e.clone()
            } else {
              Arc::new((**e).clone().with_definition_ref(ns.as_ref(), def_name.as_ref()))
            };
            self.named_enums.insert(qualified, e_norm.clone());
            self.named_enums.entry(def_name.to_string()).or_insert_with(|| e_norm.clone());
            self.enum_namespaces.entry(def_name.to_string()).or_insert_with(|| ns.to_string());
          }
          PerceusDefKind::TraitDef(t) => {
            self.named_traits.insert(format!("{ns}/{def_name}"), t.clone());
            self.named_traits.entry(def_name.to_string()).or_insert_with(|| t.clone());
            self.trait_namespaces.entry(def_name.to_string()).or_insert_with(|| ns.to_string());
          }
          PerceusDefKind::Function(f) => {
            if !matches!(f.export_kind, TypedExportKind::WasmImport { .. }) && f.rest_param.is_none() {
              self.known_user_fns.insert((ns.to_string(), def_name.to_string()));
            }
          }
          PerceusDefKind::Const(e) => {
            self.consts.insert((ns.to_string(), def_name.to_string()), e.clone());
          }
          PerceusDefKind::GlobalRef { init, value_ty } => {
            let mut tmp_locals = LocalEffTypeMap::new();
            let init_eff = resolve_effective_expr_type(init, &mut tmp_locals);
            let merged_val_ty = merge_type_evidence(value_ty, &init_eff);
            let merged_val_ty = unwrap_schema_alias(merged_val_ty.as_ref()).unwrap_or(merged_val_ty);
            let val_wasm_ty = wasm_val_type(merged_val_ty.as_ref());
            let is_heap = classify_ownership(merged_val_ty.as_ref()).is_heap_managed() && val_wasm_ty == ValType::I32;
            if is_heap {
              self.uses_heap_ref = true;
            }
            let idx = self.global_refs.len();
            let cell_offset = (idx as i32) * MIN_ALLOC_BYTES;
            self.global_refs.push(GlobalRefEntry {
              ns: ns.to_string(),
              def_name: def_name.to_string(),
              init: (**init).clone(),
              value_ty: merged_val_ty,
              val_wasm_ty,
              is_heap,
              cell_offset,
            });
            self.global_ref_by_key.insert((ns.to_string(), def_name.to_string()), idx);
          }
          _ => {}
        }
      }
    }

    // Pass 1b: index trait `ImplDef` method targets before Pass 2 collects bodies.
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        let PerceusDefKind::ImplDef(impl_def) = &def.kind else {
          continue;
        };
        let def_recv_ty = def_name
          .split_once(':')
          .and_then(|(type_short, _)| self.resolve_short_receiver_type_in_ns(ns, type_short));
        let trait_key = if let Some(origin) = &impl_def.origin {
          self.trait_canonical_key(origin)
        } else {
          let raw = impl_def.name.ref_str().trim_start_matches('.').trim_start_matches(':');
          let q = format!("{ns}/{raw}");
          if let Some(t) = self.named_traits.get(&q).or_else(|| self.named_traits.get(raw)) {
            self.trait_canonical_key(t)
          } else {
            q
          }
        };
        let origin_slots = impl_def
          .origin
          .as_ref()
          .map(|origin| self.trait_method_slots(origin))
          .unwrap_or_default();

        for (m_tag, m_expr) in &impl_def.methods {
          let clean_method = m_tag.ref_str().trim_start_matches('.').trim_start_matches(':').to_owned();
          let param_recv_ty = match &m_expr.kind {
            PerceusExprKind::Lambda { func, .. } => func.params.first().map(|p| qualify_unqualified_type_refs(&p.ty, ns, &[])),
            _ => m_expr
              .ty
              .resolve_to_fn()
              .and_then(|sig| sig.arg_types.first().map(|p| qualify_unqualified_type_refs(p, ns, &[]))),
          };
          let recv_ty = match (&def_recv_ty, &param_recv_ty) {
            (Some(d), Some(p)) if !contains_incomplete_type_slot(p.as_ref()) => Some(merge_type_evidence(d, p)),
            (Some(d), _) => Some(d.clone()),
            (None, Some(p)) if !contains_incomplete_type_slot(p.as_ref()) => Some(p.clone()),
            _ => None,
          };
          let Some(recv_ty) = recv_ty else {
            continue;
          };

          let trait_slot_sig = origin_slots.iter().find(|slot| slot.method_name == clean_method).and_then(|slot| {
            let mut self_sub = HashMap::new();
            self_sub.insert(Arc::from("Self"), recv_ty.clone());
            CalcitTypeAnnotation::Fn(slot.method_sig.clone())
              .substitute_type_vars(&self_sub)
              .resolve_to_fn()
          });

          let target = match &m_expr.kind {
            PerceusExprKind::Lambda { captures, func } if captures.is_empty() => {
              let mut specialized = (**func).clone();
              let mut self_sub = HashMap::new();
              self_sub.insert(Arc::from("Self"), recv_ty.clone());
              for (i, param) in specialized.params.iter_mut().enumerate() {
                let q = qualify_unqualified_type_refs(&param.ty, ns, &[]).substitute_type_vars(&self_sub);
                let mut merged = if i == 0 { merge_type_evidence(&q, &recv_ty) } else { q };
                if let Some(tsig) = &trait_slot_sig
                  && let Some(tp) = tsig.arg_types.get(i)
                {
                  merged = merge_type_evidence(&merged, tp);
                }
                param.ownership = classify_ownership(merged.as_ref());
                param.ty = merged;
              }
              let mut ret_q = qualify_unqualified_type_refs(&specialized.return_ty, ns, &[]).substitute_type_vars(&self_sub);
              if let Some(tsig) = &trait_slot_sig {
                ret_q = merge_type_evidence(&ret_q, &tsig.return_type);
              }
              specialized.return_ty = ret_q;

              let param_types: Vec<ValType> = specialized.params.iter().map(|p| wasm_val_type(p.ty.as_ref())).collect();
              let ret_type = wasm_val_type(specialized.return_ty.as_ref());
              let idx = self.impl_method_fns.len();
              self.impl_method_fns.push(ImplMethodFnEntry {
                owner: format!("{ns}/{def_name}.{clean_method}"),
                func: specialized,
                param_types,
                ret_type,
              });
              ImplMethodTarget::ImplFn(idx)
            }
            PerceusExprKind::GlobalRef {
              ns: target_ns,
              def: target_def,
              ..
            } => ImplMethodTarget::UserFn(target_ns.to_string(), target_def.to_string()),
            _ => continue,
          };

          if let Some(type_key) = self.monomorphized_type_key(recv_ty.as_ref(), 0) {
            self
              .impl_methods_by_type_trait
              .insert((type_key.clone(), trait_key.clone(), clean_method.clone()), target.clone());
            self
              .impl_methods_by_type_name
              .insert((type_key, clean_method.clone()), target.clone());
          }
          if let Some(base_key) = self.resolve_nominal_base_key(recv_ty.as_ref()) {
            self
              .impl_methods_by_type_trait
              .insert((base_key.clone(), trait_key.clone(), clean_method.clone()), target.clone());
            self.impl_methods_by_type_name.insert((base_key, clean_method), target);
          }
        }
      }
    }

    // Pass 2: collect concrete layouts, closures, tags, and UTF-8 string literals.
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        let owner = format!("{ns}/{def_name}");
        self.collect_type(def.schema.as_ref());
        match &def.kind {
          PerceusDefKind::StructDef(s) => {
            let dummy_ty = CalcitTypeAnnotation::struct_type(s.clone());
            self.register_struct_spec(Some(s), &dummy_ty, None);
          }
          PerceusDefKind::EnumDef(e) => {
            let dummy_ty = CalcitTypeAnnotation::enum_type(e.clone());
            self.register_enum_spec(Some(e), &dummy_ty, None);
          }
          PerceusDefKind::Function(f) => {
            let mut local_types = LocalEffTypeMap::new();
            for p in &f.params {
              self.collect_type(p.ty.as_ref());
              local_types.entry(p.local()).or_default().push(p.ty.clone());
            }
            self.collect_type(f.return_ty.as_ref());
            for expr in &f.body {
              self.collect_expr(&owner, expr, &mut local_types);
            }
          }
          PerceusDefKind::Const(_) => {}
          PerceusDefKind::GlobalRef { init, value_ty } => {
            self.collect_type(value_ty.as_ref());
            let mut local_types = LocalEffTypeMap::new();
            self.collect_expr(&owner, init, &mut local_types);
          }
          PerceusDefKind::TraitDef(_) => {}
          PerceusDefKind::ImplDef(_) => {}
        }
      }
    }

    let consts_snapshot = std::mem::take(&mut self.consts);
    for ((ns, def_name), expr) in &consts_snapshot {
      let owner = format!("{ns}/{def_name}");
      let mut local_types = LocalEffTypeMap::new();
      self.collect_expr(&owner, expr, &mut local_types);
    }
    self.consts = consts_snapshot;

    let impl_fns_snapshot = std::mem::take(&mut self.impl_method_fns);
    for entry in &impl_fns_snapshot {
      let mut local_types = LocalEffTypeMap::new();
      for p in &entry.func.params {
        self.collect_type(p.ty.as_ref());
        local_types.entry(p.local()).or_default().push(p.ty.clone());
      }
      self.collect_type(entry.func.return_ty.as_ref());
      for expr in &entry.func.body {
        self.collect_expr(&entry.owner, expr, &mut local_types);
      }
    }
    self.impl_method_fns = impl_fns_snapshot;

    self.ensure_scalar_format_strings();
    let rodata_aligned = ((self.rodata.len() as i32) + 7) & !7;
    self.global_ref_base = HEAP_BASE + rodata_aligned;
    self.finalize_dyn_vtables();
  }

  pub(crate) fn collect_type(&mut self, ty: &CalcitTypeAnnotation) {
    match ty {
      CalcitTypeAnnotation::List(elem) => {
        if classify_ownership(elem.as_ref()).is_heap_managed() {
          self.uses_heap_list = true;
        }
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Set(elem) => {
        if classify_ownership(elem.as_ref()).is_heap_managed() {
          self.uses_heap_set = true;
        }
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Ref(elem, _) => {
        if classify_ownership(elem.as_ref()).is_heap_managed() && wasm_val_type(elem.as_ref()) == ValType::I32 {
          self.uses_heap_ref = true;
        }
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Nullable(elem, _) => {
        self.collect_type(elem.as_ref());
        let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem.clone()]));
        self.register_enum_spec(None, &opt_ty, None);
      }
      CalcitTypeAnnotation::Variadic(elem) => {
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Map(k, v) => {
        if classify_ownership(k.as_ref()).is_heap_managed() || classify_ownership(v.as_ref()).is_heap_managed() {
          self.uses_heap_map = true;
        }
        self.collect_type(k.as_ref());
        self.collect_type(v.as_ref());
      }
      CalcitTypeAnnotation::TypeRef(_, items) => {
        for item in items.iter() {
          self.collect_type(item.as_ref());
        }
        if let Some(expanded) = unwrap_schema_alias(ty) {
          self.collect_type(expanded.as_ref());
        }
      }
      CalcitTypeAnnotation::Tuple(items) => {
        if let Some(elem) = CalcitTypeAnnotation::homogeneous_tuple_item(items)
          && classify_ownership(elem.as_ref()).is_heap_managed()
        {
          self.uses_heap_list = true;
        }
        for item in items.iter() {
          self.collect_type(item.as_ref());
        }
      }
      CalcitTypeAnnotation::Struct(_, items) | CalcitTypeAnnotation::Enum(_, items) => {
        for item in items.iter() {
          self.collect_type(item.as_ref());
        }
      }
      CalcitTypeAnnotation::Fn(sig) => {
        for arg in sig.arg_types.iter() {
          self.collect_type(arg.as_ref());
        }
        self.collect_type(sig.return_type.as_ref());
      }
      CalcitTypeAnnotation::TypeSlot(slot) => {
        if let Some(resolved) = resolve_type_slot(slot.as_ref()) {
          self.collect_type(resolved.as_ref());
        }
      }
      CalcitTypeAnnotation::Any => {
        self.uses_any_box = true;
      }
      CalcitTypeAnnotation::DynTrait(trait_def) => {
        self.uses_dyn_box = true;
        let dyn_display = format!("(&dyn {})", trait_def.name);
        self.intern_string(dyn_display.as_bytes());
      }
      CalcitTypeAnnotation::BufList => {
        self.uses_buf_list = true;
      }
      CalcitTypeAnnotation::Custom(_) => {
        if let Some(expanded) = unwrap_schema_alias(ty) {
          self.collect_type(expanded.as_ref());
        }
      }
      _ if is_anonymous_enum_type_or_def(None, ty) => {
        self.uses_anon_enum = true;
        if let Some(d) = ty.resolve_to_enum() {
          for v in d.variants() {
            self.intern_tag(&v.tag);
            for pt in v.payload_types.iter() {
              self.collect_type(pt.as_ref());
              if let Some(key) = self.resolve_canonical_any_key(pt.as_ref(), "") {
                self.intern_any_type_id(key);
              }
            }
          }
        }
      }
      _ => {}
    }

    if let Some(tmpl) = self.resolve_struct_template(None, ty) {
      self.register_struct_spec(None, ty, None);
      let visit_key = self
        .compute_struct_spec(None, ty, None)
        .map(|(k, _, _)| k)
        .unwrap_or_else(|| format!("struct:{}", tmpl.base_key));
      if self.collected_nominal_keys.insert(visit_key) {
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), arg.clone());
        }
        for f in &tmpl.fields {
          if bindings.is_empty() {
            if !matches!(f.ty.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
              self.collect_type(f.ty.as_ref());
            }
          } else {
            let sub = f.ty.substitute_type_vars(&bindings);
            self.collect_type(sub.as_ref());
          }
        }
      }
    }

    if let Some(tmpl) = self.resolve_enum_template(None, ty) {
      self.register_enum_spec(None, ty, None);
      let visit_key = self
        .compute_enum_spec(None, ty, None)
        .map(|(k, _, _)| k)
        .unwrap_or_else(|| format!("enum:{}", tmpl.base_key));
      if self.collected_nominal_keys.insert(visit_key) {
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), arg.clone());
        }
        for v in &tmpl.variants {
          for pt in &v.payload_types {
            if bindings.is_empty() {
              if !matches!(pt.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
                self.collect_type(pt.as_ref());
              }
            } else {
              let sub = pt.substitute_type_vars(&bindings);
              self.collect_type(sub.as_ref());
            }
          }
        }
      }
    }
  }

  pub(crate) fn collect_option_for_elem(&mut self, elem_ty: Arc<CalcitTypeAnnotation>) {
    let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem_ty]));
    self.collect_type(&opt_ty);
  }

  pub(super) fn collect_expr(&mut self, owner: &str, expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) {
    self.collect_type(expr.ty.as_ref());
    let eff_expr_ty = resolve_effective_expr_type(expr, local_types);
    if !Arc::ptr_eq(&eff_expr_ty, &expr.ty) {
      self.collect_type(eff_expr_ty.as_ref());
    }
    let buffer_decode = match &expr.kind {
      PerceusExprKind::CallProc {
        proc: CalcitProc::NativeBufferToUtf8,
        ..
      } => true,
      PerceusExprKind::CallDirect { callee_ns, callee_def, .. } => {
        callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "buffer:to-utf8"
      }
      PerceusExprKind::CallMethod { method, .. } => method.as_ref() == "to-utf8",
      PerceusExprKind::TraitCall { method, .. } => method.ref_str() == "to-utf8",
      PerceusExprKind::CallDynamic { callee, args } => {
        args.len() == 1
          && extract_literal_tag(callee).is_some_and(|tag| tag.ref_str() == "to-utf8")
          && matches!(
            resolve_effective_expr_type(&args[0], local_types).as_ref(),
            CalcitTypeAnnotation::Buffer
          )
      }
      _ => false,
    };
    if buffer_decode {
      self.uses_buffer_to_utf8 = true;
      self.intern_string(BUFFER_UTF8_ERROR);
    }
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Tag(tag)) => {
        self.intern_tag(tag);
      }
      PerceusExprKind::Literal(TypedLiteral::Str(s)) => {
        self.intern_string(s.as_bytes());
      }
      PerceusExprKind::Literal(TypedLiteral::Buffer(buf)) => {
        self.intern_string(buf);
      }
      PerceusExprKind::GlobalRef { ns, def, .. } => {
        let qualified = format!("{ns}/{def}");
        if self.named_structs.contains_key(&qualified) {
          self.intern_struct_def_id(&qualified);
        } else if let Some(s) = self.named_structs.get(def.as_ref()) {
          let s_ns = self.struct_namespaces.get(def.as_ref()).map(String::as_str);
          let tmpl = StructTemplate::from_def(s, s_ns);
          self.intern_struct_def_id(&tmpl.base_key);
        } else if self.named_enums.contains_key(&qualified) {
          self.intern_enum_def_id(&qualified);
        } else if let Some(e) = self.named_enums.get(def.as_ref()) {
          let e_ns = self.enum_namespaces.get(def.as_ref()).map(String::as_str);
          let tmpl = EnumTemplate::from_def(e, e_ns);
          self.intern_enum_def_id(&tmpl.base_key);
        } else if ns.as_ref() == "calcit.core" && matches!(def.as_ref(), "Option" | "Result") {
          self.intern_enum_def_id(&qualified);
        } else if ns.as_ref() == "calcit.core" && def.as_ref() == "None" {
          self.collect_type(expr.ty.as_ref());
        }
        self.register_global_fn_wrapper(ns.as_ref(), def.as_ref());
      }
      PerceusExprKind::TypeValue(TypedTypeValue::StructDef(s)) => {
        let s_ns = self.struct_namespaces.get(s.name.ref_str()).map(String::as_str);
        let tmpl = StructTemplate::from_def(s, s_ns);
        self.intern_struct_def_id(&tmpl.base_key);
      }
      PerceusExprKind::TypeValue(TypedTypeValue::EnumDef(e)) => {
        let e_ns = self.enum_namespaces.get(e.name().ref_str()).map(String::as_str);
        let tmpl = EnumTemplate::from_def(e, e_ns);
        self.intern_enum_def_id(&tmpl.base_key);
      }
      PerceusExprKind::Literal(_) | PerceusExprKind::Local { .. } | PerceusExprKind::TypeValue(_) | PerceusExprKind::Opaque(_) => {}
      PerceusExprKind::Dup { ty, body, .. } | PerceusExprKind::Drop { ty, body, .. } | PerceusExprKind::DropReuse { ty, body, .. } => {
        self.collect_type(ty.as_ref());
        self.collect_expr(owner, body, local_types);
      }
      PerceusExprKind::ReuseAlloc { layout, kind, .. } => {
        let layout_ty = match layout {
          ReuseLayout::Struct { struct_def, ty } => {
            self.register_struct_spec(struct_def.as_ref(), ty.as_ref(), None);
            self.collect_type(ty.as_ref());
            ty.as_ref()
          }
          ReuseLayout::Enum { enum_def, ty, .. } => {
            if is_anonymous_enum_type_or_def(enum_def.as_ref(), ty.as_ref()) {
              self.uses_anon_enum = true;
            } else {
              self.register_enum_spec(enum_def.as_ref(), ty.as_ref(), None);
            }
            self.collect_type(ty.as_ref());
            ty.as_ref()
          }
        };
        match kind {
          ReuseAllocKind::StructUpdate { updates } => {
            for u in updates {
              self.collect_expr(owner, &u.value, local_types);
            }
          }
          ReuseAllocKind::StructConstruct { struct_def, fields } => {
            let overrides: Vec<(EdnTag, ValType, RcOwnershipClass)> = fields
              .iter()
              .map(|(t, v)| {
                let v_eff = resolve_effective_expr_type(v, local_types);
                (
                  t.clone(),
                  wasm_val_type(v_eff.as_ref()),
                  effective_ownership(v.ownership, v_eff.as_ref()),
                )
              })
              .collect();
            self.register_struct_spec(struct_def.as_ref(), layout_ty, Some(&overrides));
            for (_, v) in fields {
              self.collect_expr(owner, v, local_types);
            }
          }
          ReuseAllocKind::EnumConstruct {
            enum_def,
            variant,
            variant_index,
            payloads,
          } => {
            if is_anonymous_enum_type_or_def(enum_def.as_ref(), layout_ty) {
              self.uses_anon_enum = true;
              self.intern_tag(variant);
              for p in payloads {
                let p_eff = resolve_effective_expr_type(p, local_types);
                if let Some(key) = self.resolve_canonical_any_key(p_eff.as_ref(), "") {
                  self.intern_any_type_id(key);
                }
              }
            } else {
              let actual: Vec<(ValType, RcOwnershipClass)> = payloads
                .iter()
                .map(|p| {
                  let p_eff = resolve_effective_expr_type(p, local_types);
                  (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
                })
                .collect();
              self.register_enum_spec(enum_def.as_ref(), layout_ty, Some((variant, *variant_index, &actual)));
            }
            for p in payloads {
              self.collect_expr(owner, p, local_types);
            }
          }
        }
      }
      PerceusExprKind::Let { binding, init, body } => {
        let init_eff = resolve_effective_expr_type(init, local_types);
        let bind_eff = merge_type_evidence(&binding.ty, &init_eff);
        self.collect_type(binding.ty.as_ref());
        self.collect_type(bind_eff.as_ref());
        self.collect_expr(owner, init, local_types);
        let local_key = binding.local();
        local_types.entry(local_key.clone()).or_default().push(bind_eff);
        for e in body {
          self.collect_expr(owner, e, local_types);
        }
        if let Some(stack) = local_types.get_mut(&local_key) {
          stack.pop();
        }
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.collect_expr(owner, cond, local_types);
        self.collect_expr(owner, then_branch, local_types);
        self.collect_expr(owner, else_branch, local_types);
      }
      PerceusExprKind::Recur(args) | PerceusExprKind::Do(args) => {
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::CallDynamic { callee, args } => {
        self.collect_expr(owner, callee, local_types);
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::Lambda { captures, func } => {
        let func_ptr = std::ptr::from_ref(func.as_ref()) as usize;
        if !self.lambda_by_ptr.contains_key(&func_ptr) {
          let mut cap_layout_slots = Vec::with_capacity(captures.len());
          let mut cap_entries = Vec::with_capacity(captures.len());
          let mut inner_local_types = LocalEffTypeMap::new();
          for p in &func.params {
            self.collect_type(p.ty.as_ref());
            inner_local_types.entry(p.local()).or_default().push(p.ty.clone());
          }
          for cap in captures {
            let cap_eff = local_types
              .get(&cap.local())
              .and_then(|s| s.last().cloned())
              .map(|outer| merge_type_evidence(&cap.ty, &outer))
              .unwrap_or_else(|| cap.ty.clone());
            self.collect_type(cap.ty.as_ref());
            self.collect_type(cap_eff.as_ref());
            let vt = wasm_val_type(cap_eff.as_ref());
            let cap_own = effective_ownership(cap.ownership, cap_eff.as_ref());
            cap_layout_slots.push((vt, cap_own));
            cap_entries.push((cap.clone(), vt, cap_eff.clone()));
            inner_local_types.entry(cap.local()).or_default().push(cap_eff);
          }
          let closure_layout_idx = self.register_closure_spec(&cap_layout_slots);
          let table_idx = self.next_table_idx;
          self.next_table_idx += 1;

          let cloned_func: Box<PerceusFn> = func.clone();
          let lambda_owner = format!("{owner}::<lambda_{table_idx}>");
          for body_expr in &cloned_func.body {
            self.collect_expr(&lambda_owner, body_expr, &mut inner_local_types);
          }
          let tail_eff = cloned_func
            .body
            .last()
            .map(|tail| resolve_effective_expr_type(tail, &mut inner_local_types))
            .unwrap_or_else(|| cloned_func.return_ty.clone());
          let ret_eff_ty = merge_type_evidence(&cloned_func.return_ty, &tail_eff);
          self.collect_type(cloned_func.return_ty.as_ref());
          self.collect_type(ret_eff_ty.as_ref());

          let idx = self.lambdas.len();
          self.lambdas.push(LambdaEntry {
            owner: lambda_owner,
            func: *cloned_func,
            captures: cap_entries,
            ret_eff_ty,
            closure_layout_idx,
            table_idx,
          });
          self.lambda_by_ptr.insert(func_ptr, idx);
        }
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if callee_ns.as_ref() == "calcit.core" {
          if matches!(callee_def.as_ref(), "nth" | "first" | "last" | "get")
            && let Some(first_arg) = args.first()
          {
            let recv_eff = resolve_effective_expr_type(first_arg, local_types);
            if let Some(elem_ty) = extract_list_elem_type(recv_eff.as_ref()) {
              self.collect_option_for_elem(elem_ty);
            } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) && matches!(callee_def.as_ref(), "first" | "nth") {
              self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::String));
            } else if callee_def.as_ref() == "get"
              && let Some((_, val_ty)) = extract_map_kv_types(recv_eff.as_ref())
            {
              self.collect_option_for_elem(val_ty);
            }
          }
          if matches!(callee_def.as_ref(), "reverse" | "rest" | "slice" | "concat" | "dissoc" | "assoc")
            && args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
            })
          {
            self.uses_heap_list = true;
          }
          if matches!(callee_def.as_ref(), "union" | "difference" | "intersection")
            && args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              extract_set_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
            })
          {
            self.uses_heap_set = true;
          }
          if callee_def.as_ref() == "merge"
            && args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              extract_map_kv_types(a_eff.as_ref()).is_some_and(|(kt, vt)| {
                classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed()
              })
            })
          {
            self.uses_heap_map = true;
          }
          if matches!(callee_def.as_ref(), "println" | "echo" | "eprintln") {
            self.uses_stdio_line = true;
          }
          if matches!(
            callee_def.as_ref(),
            "str" | "to-string" | "println" | "echo" | "eprintln" | "replace" | "join-string" | "&apply-proc"
          ) {
            self.uses_str_format = true;
          }
          if matches!(callee_def.as_ref(), "try-parse-cirru-edn-as" | "parse-cirru-edn-as") {
            self.intern_string(b"EDN decode error");
            if !matches!(args.get(1).map(|a| &a.kind), Some(PerceusExprKind::Literal(TypedLiteral::Str(_))))
              && let Some(PerceusExpr {
                kind: PerceusExprKind::Literal(TypedLiteral::Str(s)),
                ..
              }) = args.first()
            {
              match cirru_edn::parse(s) {
                Ok(edn) => self.collect_edn_value(&edn),
                Err(e) => {
                  self.intern_string(e.to_string().as_bytes());
                }
              }
            }
          }
          if matches!(callee_def.as_ref(), "find")
            && let Some(first_arg) = args.first()
            && let Some(elem_ty) = extract_list_elem_type(resolve_effective_expr_type(first_arg, local_types).as_ref())
          {
            self.collect_option_for_elem(elem_ty);
          }
          if matches!(callee_def.as_ref(), "str-spaced" | "&str-spaced") {
            self.intern_string(b" ");
          }
          if matches!(
            callee_def.as_ref(),
            "find-index" | "str-find-index" | "&list:max" | "&set:max" | "&list:min" | "&set:min"
          ) || (matches!(callee_def.as_ref(), "min" | "max") && args.len() == 1)
          {
            self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::Number));
          }
          if callee_def.as_ref() == "mapcat"
            && extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
          {
            self.uses_heap_list = true;
          }
          if matches!(
            callee_def.as_ref(),
            "butlast"
              | "sort"
              | "sort-by"
              | "&list:sort-by"
              | "map-indexed"
              | "destruct-list"
              | "range"
              | "repeat"
              | "split"
              | "split-lines"
          ) {
            if matches!(callee_def.as_ref(), "split" | "split-lines") {
              self.uses_heap_list = true;
            } else if callee_def.as_ref() == "repeat" {
              if let Some(first_arg) = args.first()
                && classify_ownership(resolve_effective_expr_type(first_arg, local_types).as_ref()).is_heap_managed()
              {
                self.uses_heap_list = true;
              }
            } else if let Some(first_arg) = args.first() {
              let a_eff = resolve_effective_expr_type(first_arg, local_types);
              if extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed()) {
                self.uses_heap_list = true;
              }
            }
            if extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed()) {
              self.uses_heap_list = true;
            }
          }
          if callee_def.as_ref() == "filter-map-kv"
            && let Some((kt, vt)) = extract_map_kv_types(eff_expr_ty.as_ref())
            && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
          {
            self.uses_heap_map = true;
          }
          if callee_def.as_ref() == "to-pairs" {
            self.uses_heap_set = true;
            if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref()) {
              self.collect_type(elem_ty.as_ref());
            }
          }
          if callee_def.as_ref() == "update" {
            self.uses_any_box = true;
            self.uses_anon_enum = true;
            self.uses_heap_list = true;
            self.uses_heap_map = true;
            if let Some(key) = self.resolve_canonical_any_key(&CalcitTypeAnnotation::Number, "") {
              self.intern_any_type_id(key);
            }
          }
          if callee_def.as_ref() == "option:ok-or" {
            self.collect_type(eff_expr_ty.as_ref());
          }
          if callee_def.as_ref() == "decode-map-as" {
            self.uses_any_box = true;
            if let Some(key) = self.resolve_canonical_any_key(eff_expr_ty.as_ref(), "") {
              self.intern_any_type_id(key);
            }
          }
          if let Some(refinement) = numeric_refinement_for_core_converter(callee_def.as_ref()) {
            self.collect_type(eff_expr_ty.as_ref());
            let fallback_res = CalcitTypeAnnotation::TypeRef(
              Arc::from("calcit.core/Result"),
              Arc::new(vec![
                Arc::new(CalcitTypeAnnotation::Numeric(refinement)),
                Arc::new(CalcitTypeAnnotation::String),
              ]),
            );
            self.collect_type(&fallback_res);
            let err_msg = format!("{callee_def}: value out of range");
            self.intern_string(err_msg.as_bytes());
          }
          if callee_def.as_ref() == "try-parse-cirru-edn-as" {
            self.collect_type(eff_expr_ty.as_ref());
            if let Some(ok_ty) = extract_applied_type_args(eff_expr_ty.as_ref()).into_iter().next() {
              self.collect_type(ok_ty.as_ref());
            }
            if !matches!(args.get(1).map(|a| &a.kind), Some(PerceusExprKind::Literal(TypedLiteral::Str(_))))
              && let Some(PerceusExpr {
                kind: PerceusExprKind::Literal(TypedLiteral::Str(edn_text)),
                ..
              }) = args.first()
            {
              match cirru_edn::parse(edn_text) {
                Ok(edn_val) => self.collect_edn_value(&edn_val),
                Err(err) => {
                  self.intern_string(err.to_string().as_bytes());
                }
              }
            }
          }
          if callee_def.as_ref() == "&tuple" {
            self.register_struct_spec(None, eff_expr_ty.as_ref(), None);
            if extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed()) {
              self.uses_heap_list = true;
            }
          }
          if matches!(callee_def.as_ref(), "contains-field?" | "internal/&core-contains-field-struct-impl")
            && let Some(first_arg) = args.first()
          {
            let s_eff = resolve_effective_expr_type(first_arg, local_types);
            self.register_struct_spec(None, s_eff.as_ref(), None);
          }
          if callee_def.as_ref() == "try-struct-assoc" {
            self.collect_type(eff_expr_ty.as_ref());
            if let Some(arg0) = args.first() {
              let s_eff = resolve_effective_expr_type(arg0, local_types);
              if let Some(idx) = self.register_struct_spec(None, s_eff.as_ref(), None) {
                let field_names: Vec<EdnTag> = self.structs[idx].fields.iter().map(|f| f.tag.clone()).collect();
                for f in &field_names {
                  self.intern_string(f.ref_str().as_bytes());
                }
              }
            }
            self.intern_string(b"&struct:try-with requires a struct value as prototype");
            self.intern_string(b"&struct:try-with requires field in string/tag");
            self.intern_string(b"&struct:try-with unexpected field");
            self.intern_string(b"&struct:try-with field type mismatch");
          }
          if matches!(callee_def.as_ref(), "count" | "len")
            && let Some(first_arg) = args.first()
          {
            let s_eff = resolve_effective_expr_type(first_arg, local_types);
            if self.resolve_struct_template(None, s_eff.as_ref()).is_some() {
              self.register_struct_spec(None, s_eff.as_ref(), None);
            }
          }
          if matches!(callee_def.as_ref(), "append" | "prepend")
            && args.get(1).is_some_and(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            })
          {
            self.uses_heap_list = true;
          }
          if callee_def.as_ref() == "include"
            && args[1..].iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            })
          {
            self.uses_heap_set = true;
          }
          if callee_def.as_ref() == "assoc"
            && args.len() >= 3
            && args
              .first()
              .is_some_and(|r| extract_map_kv_types(resolve_effective_expr_type(r, local_types).as_ref()).is_some())
            && args[1..].iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            })
          {
            self.uses_heap_map = true;
          }
          if callee_def.as_ref() == "ref"
            && args.first().is_some_and(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            })
          {
            self.uses_heap_ref = true;
          }
          if callee_def.as_ref() == "reset!"
            && args.get(1).is_some_and(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            })
          {
            self.uses_heap_ref = true;
          }
        }
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::CallProc { proc, args } => {
        match proc {
          CalcitProc::TurnSymbol => {
            if let Some(PerceusExpr {
              kind: PerceusExprKind::Literal(TypedLiteral::Str(s)),
              ..
            }) = args.first()
            {
              self.intern_tag(&EdnTag::new(s.as_ref()));
            }
          }
          CalcitProc::Ref => {
            if args.first().is_some_and(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            }) {
              self.uses_heap_ref = true;
            }
          }
          CalcitProc::Append | CalcitProc::Prepend | CalcitProc::NativeListAppend | CalcitProc::NativeListPrepend => {
            if args.get(1).is_some_and(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            }) {
              self.uses_heap_list = true;
            }
          }
          CalcitProc::List => {
            if args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            }) {
              self.uses_heap_list = true;
            }
          }
          CalcitProc::Set => {
            if args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            }) {
              self.uses_heap_set = true;
            }
          }
          CalcitProc::NativeInclude => {
            if args.iter().skip(1).any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            }) {
              self.uses_heap_set = true;
            }
          }
          CalcitProc::NativeMap => {
            if args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            }) {
              self.uses_heap_map = true;
            }
          }
          CalcitProc::NativeMapAssoc => {
            if args.iter().skip(1).any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            }) {
              self.uses_heap_map = true;
            }
          }
          CalcitProc::NativeMapGet => {
            if let Some((_, val_ty)) = args
              .first()
              .and_then(|m| extract_map_kv_types(resolve_effective_expr_type(m, local_types).as_ref()))
            {
              self.collect_option_for_elem(val_ty);
            }
          }
          CalcitProc::NativeListFirst | CalcitProc::NativeListLast | CalcitProc::NativeListNth => {
            if let Some(elem_ty) = args
              .first()
              .and_then(|a| extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()))
            {
              self.collect_option_for_elem(elem_ty);
            }
          }
          CalcitProc::NativeStrFirst | CalcitProc::NativeStrNth => {
            self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::String));
          }
          CalcitProc::NativeStr | CalcitProc::TurnString | CalcitProc::NativeStrReplace | CalcitProc::Raise => {
            self.uses_str_format = true;
          }
          CalcitProc::TypeOf => {
            self.uses_type_of = true;
          }
          CalcitProc::NativeNumberFits => {
            for refinement in [
              CalcitNumericRefinement::Int8,
              CalcitNumericRefinement::UInt8,
              CalcitNumericRefinement::Int16,
              CalcitNumericRefinement::UInt16,
              CalcitNumericRefinement::Int32,
              CalcitNumericRefinement::UInt32,
              CalcitNumericRefinement::Int64,
              CalcitNumericRefinement::UInt64,
              CalcitNumericRefinement::Float32,
              CalcitNumericRefinement::Float64,
              CalcitNumericRefinement::Char,
            ] {
              self.intern_tag(&EdnTag::new(refinement.tag_name()));
            }
          }
          CalcitProc::NativeEnum | CalcitProc::NativeEnumAssoc => {
            self.uses_anon_enum = true;
            if let Some(PerceusExpr {
              kind: PerceusExprKind::Literal(TypedLiteral::Tag(t)),
              ..
            }) = args.first()
            {
              self.intern_tag(t);
            }
            for a in args {
              let a_eff = resolve_effective_expr_type(a, local_types);
              if let Some(key) = self.resolve_canonical_any_key(a_eff.as_ref(), "") {
                self.intern_any_type_id(key);
              }
            }
          }
          CalcitProc::NativeBufListNew
          | CalcitProc::NativeBufListPush
          | CalcitProc::NativeBufListConcat
          | CalcitProc::NativeBufListToList
          | CalcitProc::NativeBufListCount => {
            self.uses_buf_list = true;
            if args.iter().skip(1).any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
                || extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
            }) || extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
            {
              self.uses_heap_list = true;
            }
          }
          CalcitProc::NativeStructDefinition => {
            self.collect_type(eff_expr_ty.as_ref());
            if let Some(arg0) = args.first() {
              let s_eff = resolve_effective_expr_type(arg0, local_types);
              self.register_struct_spec(None, s_eff.as_ref(), None);
            }
          }
          CalcitProc::NativeEnumDefinition => {
            self.collect_type(eff_expr_ty.as_ref());
            if let Some(arg0) = args.first() {
              let e_eff = resolve_effective_expr_type(arg0, local_types);
              if !is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
                self.register_enum_spec(None, e_eff.as_ref(), None);
              }
            }
          }
          CalcitProc::ParseFloat => {
            self.collect_type(eff_expr_ty.as_ref());
          }
          CalcitProc::NativeSetDestruct => {
            self.collect_type(eff_expr_ty.as_ref());
            if let Some(arg0) = args.first() {
              let s_eff = resolve_effective_expr_type(arg0, local_types);
              if extract_set_elem_type(s_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed()) {
                self.uses_heap_set = true;
              }
            }
          }
          CalcitProc::NativeMapDestruct => {
            self.collect_type(eff_expr_ty.as_ref());
            if let Some(arg0) = args.first() {
              let m_eff = resolve_effective_expr_type(arg0, local_types);
              if let Some((kt, vt)) = extract_map_kv_types(m_eff.as_ref())
                && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
              {
                self.uses_heap_map = true;
              }
            }
          }
          CalcitProc::NativeListToSet => {
            if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref()).or_else(|| {
              args
                .first()
                .and_then(|a| extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()))
            }) && classify_ownership(elem_ty.as_ref()).is_heap_managed()
            {
              self.uses_heap_set = true;
            }
          }
          CalcitProc::NativeListDistinct => {
            if let Some(elem_ty) = extract_list_elem_type(eff_expr_ty.as_ref()).or_else(|| {
              args
                .first()
                .and_then(|a| extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()))
            }) && classify_ownership(elem_ty.as_ref()).is_heap_managed()
            {
              self.uses_heap_list = true;
            }
          }
          CalcitProc::NativeMapVals => {
            if let Some(elem_ty) = extract_list_elem_type(eff_expr_ty.as_ref())
              && classify_ownership(elem_ty.as_ref()).is_heap_managed()
            {
              self.uses_heap_list = true;
            }
          }
          CalcitProc::NativeMapCommonKeys | CalcitProc::NativeMapDiffKeys => {
            if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref())
              && classify_ownership(elem_ty.as_ref()).is_heap_managed()
            {
              self.uses_heap_set = true;
            }
          }
          CalcitProc::NativeMapDiffNew => {
            if let Some((kt, vt)) = extract_map_kv_types(eff_expr_ty.as_ref())
              && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
            {
              self.uses_heap_map = true;
            }
          }
          CalcitProc::NativeMapDiffTriple => {
            self.collect_type(eff_expr_ty.as_ref());
            self.uses_heap_list = true;
            if let Some(arg0) = args.first() {
              let m_eff = resolve_effective_expr_type(arg0, local_types);
              if let Some((kt, _)) = extract_map_kv_types(m_eff.as_ref())
                && classify_ownership(kt.as_ref()).is_heap_managed()
              {
                self.uses_heap_set = true;
              }
            }
            if let Some(arg1) = args.get(1) {
              let m_eff = resolve_effective_expr_type(arg1, local_types);
              if let Some((kt, vt)) = extract_map_kv_types(m_eff.as_ref())
                && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
              {
                self.uses_heap_map = true;
              }
            }
          }
          CalcitProc::NativeListFoldlShortcut => {
            self.uses_anon_enum = true;
            if let Some(arg0) = args.first() {
              let xs_eff = resolve_effective_expr_type(arg0, local_types);
              if let Some((kt, vt)) = extract_map_kv_types(xs_eff.as_ref()) {
                let pair_ty = CalcitTypeAnnotation::Tuple(Arc::new(vec![kt.clone(), vt.clone()]));
                self.collect_type(&pair_ty);
                if classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed() {
                  self.uses_heap_list = true;
                }
              }
            }
          }
          CalcitProc::NativeStructToMap | CalcitProc::NativeStructTryToMap => {
            if let Some(arg0) = args.first() {
              let s_eff = resolve_effective_expr_type(arg0, local_types);
              self.register_struct_spec(None, s_eff.as_ref(), None);
              if let Some((_, vt)) = extract_map_kv_types(eff_expr_ty.as_ref())
                && classify_ownership(vt.as_ref()).is_heap_managed()
              {
                self.uses_heap_map = true;
              }
            }
          }
          CalcitProc::NativeStructTryWith => {
            self.collect_type(eff_expr_ty.as_ref());
            if let Some(arg0) = args.first() {
              let s_eff = resolve_effective_expr_type(arg0, local_types);
              if let Some(idx) = self.register_struct_spec(None, s_eff.as_ref(), None) {
                let field_names: Vec<EdnTag> = self.structs[idx].fields.iter().map(|f| f.tag.clone()).collect();
                for f in &field_names {
                  self.intern_string(f.ref_str().as_bytes());
                }
              }
            }
            self.intern_string(b"&struct:try-with requires a struct value as prototype");
            self.intern_string(b"&struct:try-with requires field in string/tag");
            self.intern_string(b"&struct:try-with unexpected field");
            self.intern_string(b"&struct:try-with field type mismatch");
          }
          CalcitProc::NativeStructGetName | CalcitProc::NativeStructFieldTag | CalcitProc::NativeStructMatches => {
            for a in args {
              let s_eff = resolve_effective_expr_type(a, local_types);
              self.register_struct_spec(None, s_eff.as_ref(), None);
            }
          }
          CalcitProc::ToPairs => {
            self.uses_heap_set = true;
            if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref()) {
              self.collect_type(elem_ty.as_ref());
            }
          }
          CalcitProc::NativeMapToList => {
            self.uses_heap_list = true;
            if let Some(elem_ty) = extract_list_elem_type(eff_expr_ty.as_ref()) {
              self.collect_type(elem_ty.as_ref());
            }
          }
          CalcitProc::NativeMapKeys => {
            if let Some(elem_ty) = extract_set_elem_type(eff_expr_ty.as_ref())
              && classify_ownership(elem_ty.as_ref()).is_heap_managed()
            {
              self.uses_heap_set = true;
            }
          }
          CalcitProc::Split | CalcitProc::SplitLines => {
            self.uses_heap_list = true;
          }
          CalcitProc::NativeSetToList => {
            if let Some(elem_ty) = extract_list_elem_type(eff_expr_ty.as_ref())
              && classify_ownership(elem_ty.as_ref()).is_heap_managed()
            {
              self.uses_heap_list = true;
            }
          }
          CalcitProc::NativeListReverse
          | CalcitProc::NativeListSlice
          | CalcitProc::NativeListConcat
          | CalcitProc::NativeListAssoc
          | CalcitProc::NativeListAssocBefore
          | CalcitProc::NativeListAssocAfter
          | CalcitProc::NativeListButlast
          | CalcitProc::Butlast
          | CalcitProc::NativeListSort
          | CalcitProc::Sort
          | CalcitProc::NativeListDissoc => {
            if args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              extract_list_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
                || effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            }) {
              self.uses_heap_list = true;
            }
          }
          CalcitProc::NativeUnion | CalcitProc::NativeDifference | CalcitProc::NativeSetIntersection => {
            if args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              extract_set_elem_type(a_eff.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
            }) {
              self.uses_heap_set = true;
            }
          }
          CalcitProc::NativeMerge
            if args.iter().any(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              extract_map_kv_types(a_eff.as_ref()).is_some_and(|(kt, vt)| {
                classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed()
              })
            }) =>
          {
            self.uses_heap_map = true;
          }
          _ => {}
        }
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        let recv_eff = resolve_effective_expr_type(receiver, local_types);
        let clean_m = method.trim_start_matches('.').trim_start_matches(':');
        if matches!(clean_m, "to-string" | "join-string" | "join" | "debug") {
          self.uses_str_format = true;
        }
        if matches!(clean_m, "max" | "min") {
          self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::Number));
        }
        if matches!(clean_m, "to-pairs" | "to-list") && extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.uses_heap_set = true;
          self.uses_heap_list = true;
          self.collect_type(eff_expr_ty.as_ref());
        }
        if clean_m == "flat-map"
          && extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
        {
          self.uses_heap_list = true;
        }
        if matches!(clean_m, "append" | "prepend")
          && args.first().is_some_and(|a| {
            let a_eff = resolve_effective_expr_type(a, local_types);
            effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_list = true;
        }
        if clean_m == "include"
          && args.iter().any(|a| {
            let a_eff = resolve_effective_expr_type(a, local_types);
            effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_set = true;
        }
        if clean_m == "assoc"
          && extract_map_kv_types(recv_eff.as_ref()).is_some()
          && args.iter().any(|a| {
            let a_eff = resolve_effective_expr_type(a, local_types);
            effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_map = true;
        }
        if clean_m == "find-index" {
          self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::Number));
        }
        if matches!(clean_m, "max" | "min") {
          self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::Number));
        }
        if matches!(clean_m, "nth" | "first") && matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.collect_option_for_elem(Arc::new(CalcitTypeAnnotation::String));
        }
        if clean_m == "keys"
          && let Some((kt, _)) = extract_map_kv_types(recv_eff.as_ref())
          && classify_ownership(kt.as_ref()).is_heap_managed()
        {
          self.uses_heap_set = true;
        }
        if clean_m == "to-list"
          && let Some(et) = extract_set_elem_type(recv_eff.as_ref())
          && classify_ownership(et.as_ref()).is_heap_managed()
        {
          self.uses_heap_list = true;
        }
        if clean_m == "flat-map"
          && extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
        {
          self.uses_heap_list = true;
        }
        if clean_m == "merge"
          && let Some((kt, vt)) = extract_map_kv_types(recv_eff.as_ref())
          && (classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed())
        {
          self.uses_heap_map = true;
        }
        if clean_m == "union"
          && let Some(et) = extract_set_elem_type(recv_eff.as_ref())
          && classify_ownership(et.as_ref()).is_heap_managed()
        {
          self.uses_heap_set = true;
        }
        if clean_m == "ok-or" {
          self.collect_type(eff_expr_ty.as_ref());
        }
        if clean_m == "contains-field?" {
          self.register_struct_spec(None, recv_eff.as_ref(), None);
        }
        if matches!(clean_m, "get" | "nth" | "first" | "last")
          && let Some(elem_ty) = extract_list_elem_type(recv_eff.as_ref())
        {
          self.collect_option_for_elem(elem_ty);
        }
        if (clean_m == "get" || args.is_empty())
          && let Some((_, val_ty)) = extract_map_kv_types(recv_eff.as_ref())
        {
          if args.is_empty() && !matches!(clean_m, "len" | "count" | "empty?" | "blank?" | "empty" | "keys") {
            self.intern_tag(&EdnTag::new(clean_m));
          }
          self.collect_option_for_elem(val_ty);
        }
        self.collect_expr(owner, receiver, local_types);
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::TraitCall {
        trait_ref,
        method,
        receiver,
        args,
        ..
      } => {
        let recv_eff = resolve_effective_expr_type(receiver, local_types);
        if matches!(method.ref_str(), "to-string" | ".to-string" | "debug" | ".debug") {
          self.uses_str_format = true;
        }
        if method.ref_str() == "get"
          && let Some((_, val_ty)) = extract_map_kv_types(recv_eff.as_ref())
        {
          self.collect_option_for_elem(val_ty);
        }
        self.collect_expr(owner, trait_ref, local_types);
        self.collect_expr(owner, receiver, local_types);
        for a in args {
          self.collect_expr(owner, a, local_types);
        }
      }
      PerceusExprKind::ListLiteral { elem_ty, elements } => {
        self.collect_type(elem_ty.as_ref());
        if elements.iter().any(|e| {
          let e_eff = resolve_effective_expr_type(e, local_types);
          effective_ownership(e.ownership, e_eff.as_ref()).is_heap_managed()
        }) || classify_ownership(elem_ty.as_ref()).is_heap_managed()
          || extract_list_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
        {
          self.uses_heap_list = true;
        }
        for e in elements {
          self.collect_expr(owner, e, local_types);
        }
      }
      PerceusExprKind::SetLiteral { elem_ty, elements } => {
        self.collect_type(elem_ty.as_ref());
        if elements.iter().any(|e| {
          let e_eff = resolve_effective_expr_type(e, local_types);
          effective_ownership(e.ownership, e_eff.as_ref()).is_heap_managed()
        }) || classify_ownership(elem_ty.as_ref()).is_heap_managed()
          || extract_set_elem_type(eff_expr_ty.as_ref()).is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed())
        {
          self.uses_heap_set = true;
        }
        for e in elements {
          self.collect_expr(owner, e, local_types);
        }
      }
      PerceusExprKind::MapLiteral { key_ty, val_ty, entries } => {
        self.collect_type(key_ty.as_ref());
        self.collect_type(val_ty.as_ref());
        if entries.iter().any(|(k, v)| {
          let k_eff = resolve_effective_expr_type(k, local_types);
          let v_eff = resolve_effective_expr_type(v, local_types);
          effective_ownership(k.ownership, k_eff.as_ref()).is_heap_managed()
            || effective_ownership(v.ownership, v_eff.as_ref()).is_heap_managed()
        }) || classify_ownership(key_ty.as_ref()).is_heap_managed()
          || classify_ownership(val_ty.as_ref()).is_heap_managed()
          || extract_map_kv_types(eff_expr_ty.as_ref()).is_some_and(|(kt, vt)| {
            classify_ownership(kt.as_ref()).is_heap_managed() || classify_ownership(vt.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_map = true;
        }
        for (k, v) in entries {
          self.collect_expr(owner, k, local_types);
          self.collect_expr(owner, v, local_types);
        }
      }
      PerceusExprKind::StructConstruct { struct_def, fields } => {
        let overrides: Vec<(EdnTag, ValType, RcOwnershipClass)> = fields
          .iter()
          .map(|(t, v)| {
            let v_eff = resolve_effective_expr_type(v, local_types);
            (
              t.clone(),
              wasm_val_type(v_eff.as_ref()),
              effective_ownership(v.ownership, v_eff.as_ref()),
            )
          })
          .collect();
        self.register_struct_spec(struct_def.as_ref(), eff_expr_ty.as_ref(), Some(&overrides));
        for (_, v) in fields {
          self.collect_expr(owner, v, local_types);
        }
      }
      PerceusExprKind::StructFieldGet { target, .. } => {
        let target_eff = resolve_effective_expr_type(target, local_types);
        self.register_struct_spec(None, target_eff.as_ref(), None);
        self.collect_expr(owner, target, local_types);
      }
      PerceusExprKind::StructFieldUpdate { target, updates } => {
        let target_eff = resolve_effective_expr_type(target, local_types);
        self.register_struct_spec(None, target_eff.as_ref(), None);
        self.register_struct_spec(None, eff_expr_ty.as_ref(), None);
        self.collect_expr(owner, target, local_types);
        for u in updates {
          self.collect_expr(owner, &u.value, local_types);
        }
      }
      PerceusExprKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        if is_anonymous_enum_type_or_def(enum_def.as_ref(), eff_expr_ty.as_ref()) {
          self.uses_anon_enum = true;
          self.intern_tag(variant);
          for p in payloads {
            let p_eff = resolve_effective_expr_type(p, local_types);
            if let Some(key) = self.resolve_canonical_any_key(p_eff.as_ref(), "") {
              self.intern_any_type_id(key);
            }
          }
        } else {
          let actual: Vec<(ValType, RcOwnershipClass)> = payloads
            .iter()
            .map(|p| {
              let p_eff = resolve_effective_expr_type(p, local_types);
              (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
            })
            .collect();
          self.register_enum_spec(enum_def.as_ref(), eff_expr_ty.as_ref(), Some((variant, *variant_index, &actual)));
        }
        for p in payloads {
          self.collect_expr(owner, p, local_types);
        }
      }
      PerceusExprKind::Match { scrutinee, enum_def, arms } => {
        let scrut_eff = resolve_effective_expr_type(scrutinee, local_types);
        if is_anonymous_enum_type_or_def(enum_def.as_ref(), scrut_eff.as_ref()) {
          self.uses_anon_enum = true;
          for arm in arms {
            if let PerceusMatchPattern::Variant { tag, .. } = &arm.pattern {
              self.intern_tag(tag);
            }
          }
        } else {
          self.register_enum_spec(enum_def.as_ref(), scrut_eff.as_ref(), None);
        }
        self.collect_expr(owner, scrutinee, local_types);
        for arm in arms {
          let mut bound_keys = Vec::new();
          if let PerceusMatchPattern::Variant {
            tag,
            variant_index,
            bindings,
          } = &arm.pattern
          {
            for (j, b) in bindings.iter().enumerate() {
              let b_eff = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_eff.as_ref(), tag, *variant_index, j)
                .map(|inst| merge_type_evidence(&b.ty, &inst))
                .unwrap_or_else(|| b.ty.clone());
              self.collect_type(b.ty.as_ref());
              self.collect_type(b_eff.as_ref());
              let key = b.local();
              local_types.entry(key.clone()).or_default().push(b_eff);
              bound_keys.push(key);
            }
          }
          self.collect_expr(owner, &arm.body, local_types);
          for key in bound_keys {
            if let Some(stack) = local_types.get_mut(&key) {
              stack.pop();
            }
          }
        }
      }
      PerceusExprKind::AnyBox { value, type_key, .. } => {
        self.uses_any_box = true;
        let val_eff = resolve_effective_expr_type(value, local_types);
        let val_eff = unwrap_schema_alias(val_eff.as_ref()).unwrap_or(val_eff);
        self.collect_type(val_eff.as_ref());
        if let Some(key) = self.resolve_canonical_any_key(val_eff.as_ref(), type_key.as_ref()) {
          let tag_id = self.intern_any_type_id(key);
          self.boxed_any_types.entry(tag_id).or_insert(val_eff);
        }
        self.collect_expr(owner, value, local_types);
      }
      PerceusExprKind::AnyDowncast {
        boxed,
        target_ty,
        type_key,
        ..
      } => {
        self.uses_any_box = true;
        let norm_target = unwrap_schema_alias(target_ty.as_ref()).unwrap_or_else(|| target_ty.clone());
        self.collect_type(norm_target.as_ref());
        self.collect_option_for_elem(norm_target.clone());
        if let Some(key) = self.resolve_canonical_any_key(norm_target.as_ref(), type_key.as_ref()) {
          self.intern_any_type_id(key);
        }
        self.collect_expr(owner, boxed, local_types);
      }
      PerceusExprKind::DynBox { value, trait_def } => {
        self.uses_dyn_box = true;
        let val_eff = resolve_effective_expr_type(value, local_types);
        let val_eff = unwrap_schema_alias(val_eff.as_ref()).unwrap_or(val_eff);
        self.collect_type(val_eff.as_ref());
        self.register_dyn_box(trait_def, &val_eff);
        self.collect_expr(owner, value, local_types);
      }
      PerceusExprKind::ResetRef { target, value } => {
        let val_eff = resolve_effective_expr_type(value, local_types);
        if effective_ownership(value.ownership, val_eff.as_ref()).is_heap_managed() {
          self.uses_heap_ref = true;
        }
        self.collect_expr(owner, target, local_types);
        self.collect_expr(owner, value, local_types);
      }
    }
  }
}
