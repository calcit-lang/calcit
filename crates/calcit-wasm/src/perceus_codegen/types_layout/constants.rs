//! Runtime linear-memory layout constants, descriptor IDs, global/function indices, and memory argument helpers.

use super::super::*;

// ---------------------------------------------------------------------------
// Runtime Layout Constants & Indices
// ---------------------------------------------------------------------------

/// Free-list bucket table lives at `64..576` (128 `i32` head pointers for
/// 8-byte size classes up to 1016 bytes). Address-ordered coalescing large-block
/// (`>= 1024` bytes) free-list head lives at `640`. Heap bump allocation starts at 1024.
pub(in crate::perceus_codegen) const FREE_LIST_TABLE_BASE: i32 = 64;
pub(in crate::perceus_codegen) const FREE_LIST_BUCKETS: i32 = 128;
pub(crate) const FREE_LIST_MAX_BYTES: i32 = FREE_LIST_BUCKETS * 8;
pub(crate) const LARGE_BLOCK_SIZE_TAG: i32 = 0xFFFF;
pub(in crate::perceus_codegen) const LARGE_BLOCK_KIND_ONLY: i32 = LARGE_BLOCK_SIZE_TAG << 16;
pub(in crate::perceus_codegen) const LARGE_BLOCK_PREFIX_BYTES: i32 = 8;
pub(in crate::perceus_codegen) const LARGE_BLOCK_MIN_SPLIT_REM: i32 = FREE_LIST_MAX_BYTES + LARGE_BLOCK_PREFIX_BYTES;
pub(in crate::perceus_codegen) const LARGE_FREE_LIST_HEAD: i32 = 640;
pub(crate) const DYN_TAG_HEAD_ADDR: i32 = 648;
pub(crate) const DYN_TAG_COUNT_ADDR: i32 = 652;
pub(crate) const HEAP_BASE: i32 = 1024;
pub(crate) const MIN_ALLOC_BYTES: i32 = 16;
pub(crate) const HASH_INDEX_THRESHOLD: i32 = 16;
pub(crate) const HASH_INDEX_COOKIE_XOR: i32 = 0x4849_4458;

pub(crate) fn collection_hash_nbuckets(cap: i32) -> i32 {
  debug_assert!(cap > HASH_INDEX_THRESHOLD);
  (((cap as u32) << 1).next_power_of_two()) as i32
}

pub(crate) fn collection_hashed_total_bytes(cap: i32, stride_shift: u32) -> i32 {
  let entries_bytes = (16 + (cap << stride_shift)).max(MIN_ALLOC_BYTES);
  if cap <= HASH_INDEX_THRESHOLD {
    entries_bytes
  } else {
    let nbuckets = collection_hash_nbuckets(cap);
    entries_bytes + 8 + (nbuckets << 2)
  }
}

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
pub(in crate::perceus_codegen) const DESC_ANON_ENUM: i32 = 16;
pub(in crate::perceus_codegen) const DESC_BUF_LIST: i32 = 17;
pub(crate) const DESC_SYMBOL: i32 = 18;
pub(crate) const DESC_CIRRU_QUOTE: i32 = 19;
pub(in crate::perceus_codegen) const FIRST_NOMINAL_DESC_ID: i32 = 20;

pub(crate) const BOXED_EXISTENTIAL_BYTES: i32 = 24;
pub(crate) const ANY_KIND_AND_SIZE: i32 = (BOXED_EXISTENTIAL_BYTES << 16) | DESC_ANY;
pub(in crate::perceus_codegen) const DYN_TRAIT_KIND_AND_SIZE: i32 = (BOXED_EXISTENTIAL_BYTES << 16) | DESC_DYN_TRAIT;
pub(in crate::perceus_codegen) const F64_FMT_SCRATCH_BASE: i32 = 576;
pub(in crate::perceus_codegen) const F64_FMT_SCRATCH_END: i32 = 640;

pub(crate) fn map_desc_id(key_heap: bool, val_heap: bool) -> i32 {
  match (key_heap, val_heap) {
    (false, false) => DESC_MAP_SS,
    (false, true) => DESC_MAP_SH,
    (true, false) => DESC_MAP_HS,
    (true, true) => DESC_MAP_HH,
  }
}

pub(in crate::perceus_codegen) const GLOBAL_HEAP_PTR: u32 = 0;
pub(crate) const GLOBAL_LIVE_ALLOCS: u32 = 1;
pub(in crate::perceus_codegen) const GLOBAL_TOTAL_ALLOCS: u32 = 2;
pub(in crate::perceus_codegen) const GLOBAL_REUSE_HITS: u32 = 3;
pub(in crate::perceus_codegen) const GLOBAL_LARGE_FREE_FINGER: u32 = 4;
pub(in crate::perceus_codegen) const GLOBAL_REFS_INITED: u32 = 5;
pub(in crate::perceus_codegen) const GLOBAL_NUMBER_STACK: u32 = 6;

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
pub(in crate::perceus_codegen) const BUFFER_UTF8_ERROR: &[u8] = b"invalid UTF-8 bytes";
pub(crate) const FN_COS_F64: u32 = 29;
pub(crate) const FN_LIST_BOUNDS_TRAP: u32 = 30;
pub(crate) const FN_HASHED_COLL_BYTES: u32 = 31;
pub(crate) const FN_HASHED_COLL_INIT_TRAILER: u32 = 32;
pub(crate) const FN_HASHED_COLL_TRAILER: u32 = 33;
pub(crate) const RUNTIME_FN_COUNT: u32 = 34;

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
