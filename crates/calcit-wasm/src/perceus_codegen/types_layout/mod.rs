//! Runtime memory layout constants, descriptor IDs, function indices, nominal struct/enum
//! templates, ownership classification, and [`TypeRegistry`].

mod collect;
mod collect_calls;
mod collect_expr;
mod constants;
mod registry;
mod templates;
mod type_evidence;

pub(super) use constants::*;
pub(super) use registry::*;
pub(super) use templates::*;
pub(super) use type_evidence::*;

pub(crate) use constants::{
  ANY_KIND_AND_SIZE, BOXED_EXISTENTIAL_BYTES, DESC_ANY, DESC_BUFFER, DESC_CIRRU_QUOTE, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_MAP_HH,
  DESC_MAP_HS, DESC_MAP_SH, DESC_MAP_SS, DESC_REF_HEAP, DESC_REF_SCALAR, DESC_SET_HEAP, DESC_SET_SCALAR, DESC_STRING, DESC_SYMBOL,
  DYN_TAG_COUNT_ADDR, DYN_TAG_HEAD_ADDR, FN_ALLOC, FN_DISPATCH_EQ_BORROW, FN_DISPATCH_HASH_BORROW, FN_F64_TO_STR, FN_FREE,
  FN_HAMT_COLLECT_ENTRIES, FN_HAMT_FIRST_ENTRY, FN_HAMT_ITER_INIT, FN_HAMT_ITER_NEXT, FN_HAMT_MAP_ASSOC, FN_HAMT_MAP_DISSOC,
  FN_HAMT_MAP_EQ, FN_HAMT_MAP_GET, FN_HAMT_MAP_HASH, FN_HAMT_SET_CONTAINS, FN_HAMT_SET_EQ, FN_HAMT_SET_EXCLUDE, FN_HAMT_SET_HASH,
  FN_HAMT_SET_INCLUDE, FN_HAMT_VAL_HASH, FN_LIST_PREPARE_APPEND, FN_RC_DROP, FN_RC_DUP, FN_STR_EQ_BORROW, FN_STR_FROM_RODATA,
  FREE_LIST_MAX_BYTES, GLOBAL_LIVE_ALLOCS, HAMT_MODE_HEAP, HAMT_MODE_STR, HAMT_MODE_TAG, HEAP_BASE, LARGE_BLOCK_SIZE_TAG,
  MIN_ALLOC_BYTES, compute_header_size_tag, hamt_map_flags, hamt_slot_mode, map_desc_id, mem_f64, mem_i32, mem_i64, mem_u8,
};
pub(crate) use registry::TypeRegistry;
pub(crate) use templates::{EnumLayout, StructLayout, UserFnInfo, unwrap_schema_alias, wasm_val_type};
pub(crate) use type_evidence::{
  LocalEffTypeMap, classify_ownership, effective_ownership, extract_applied_type_args, extract_list_elem_type, extract_map_kv_types,
  extract_set_elem_type, resolve_effective_expr_type, resolve_enum_variant_payload_type, resolve_union_def,
};
