//! Linear-memory Perceus RC WebAssembly codegen backend (#3234, #3264).
//!
//! Compiles a verified [`calcit_core::perceus_rc::PerceusProgram`] directly to a
//! standalone WebAssembly binary module (`.wasm`) using `wasm-encoder`, with:
//!
//! - Unboxed scalars (`f64` for `Number`/`Numeric`, `i32` for `Bool`/`Tag`/`Unit`/`Nil`).
//! - 8-byte aligned linear-memory heap objects with header `[rc: i32, kind_and_size: i32, payload...]`,
//!   covering UTF-8 `String`s, persistent/in-place `List<T>` buffers, and monomorphized nominal
//!   `Struct`/`Enum` values (`Option<T>`, `Result<T, E>`, and user-defined ADTs).
//! - Size-class segregated free-list + bump allocator (`$alloc`, `$free`).
//! - Exact Perceus reference counting (`$rc_dup`, `$rc_drop`, `$rc_drop_children`),
//!   in-place reuse (`$rc_drop_reuse`, `$alloc_reuse`, and `rc == 1` list capacity reuse),
//!   and tail-loop `Recur` lowering.
//! - Exported allocation counters (`__perceus_live_allocs`, `__perceus_total_allocs`,
//!   `__perceus_reuse_hits`) for deterministic zero-leak and O(1) reuse verification.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use calcit_core::calcit::{CalcitEnumDef, CalcitProc, CalcitStructDef, CalcitTypeAnnotation, resolve_type_slot};
use calcit_core::perceus_rc::{
  PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusLocal, PerceusMatchPattern, PerceusProgram, RcOwnershipClass,
  ReuseAllocKind, ReuseLayout, ReuseToken, classify_ownership,
};
use calcit_core::typed_ir::{TypedExportKind, TypedLiteral};
use cirru_edn::EdnTag;
use wasm_encoder::{
  BlockType, CodeSection, ConstExpr, DataSection, ExportKind, ExportSection, Function, FunctionSection, GlobalSection, GlobalType,
  Ieee64, Instruction, MemArg, MemorySection, MemoryType, Module, TypeSection, ValType,
};

// ---------------------------------------------------------------------------
// Public API & Error Types
// ---------------------------------------------------------------------------

/// Structured error returned when a [`PerceusProgram`] contains an unsupported
/// construct or fails codegen invariants.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PerceusCodegenError {
  pub context: String,
  pub message: String,
}

impl PerceusCodegenError {
  pub fn new(context: impl Into<String>, message: impl Into<String>) -> Self {
    Self {
      context: context.into(),
      message: message.into(),
    }
  }
}

impl fmt::Display for PerceusCodegenError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "perceus-wasm codegen error in {}: {}", self.context, self.message)
  }
}

impl std::error::Error for PerceusCodegenError {}

/// Configuration options for [`emit_perceus_program_to_wasm`].
#[derive(Clone, Debug, Default)]
pub struct PerceusWasmOptions {
  /// Optional entry function `(namespace, def_name)` to also export as `"main"`.
  pub entry: Option<(String, String)>,
  /// Initial linear memory size in 64 KiB pages (defaults to 16 pages = 1 MiB).
  pub initial_memory_pages: Option<u64>,
}

/// Compile a verified [`PerceusProgram`] into a valid WebAssembly binary module.
pub fn emit_perceus_program_to_wasm(program: &PerceusProgram, options: &PerceusWasmOptions) -> Result<Vec<u8>, PerceusCodegenError> {
  let mut registry = TypeRegistry::default();
  registry.collect_program(program);

  // Collect all compilable top-level functions in deterministic order.
  let mut fn_entries: Vec<(String, String, &PerceusFn)> = Vec::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let PerceusDefKind::Function(perceus_fn) = &def.kind {
        if matches!(perceus_fn.export_kind, TypedExportKind::WasmImport { .. }) {
          return Err(PerceusCodegenError::new(
            format!("{ns}/{def_name}"),
            "WasmImport functions are not yet supported by the Perceus RC prototype backend",
          ));
        }
        if perceus_fn.rest_param.is_some() {
          return Err(PerceusCodegenError::new(
            format!("{ns}/{def_name}"),
            "variadic rest parameters are not yet supported by the Perceus RC prototype backend",
          ));
        }
        fn_entries.push((ns.to_string(), def_name.to_string(), perceus_fn));
      }
    }
  }

  let mut type_sec = TypeSection::new();
  let mut func_sec = FunctionSection::new();
  let mut code_sec = CodeSection::new();
  let mut export_sec = ExportSection::new();
  let mut sig_cache: HashMap<(Vec<ValType>, Vec<ValType>), u32> = HashMap::new();

  let intern_sig = |type_sec: &mut TypeSection,
                    sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
                    params: Vec<ValType>,
                    results: Vec<ValType>|
   -> u32 {
    let key = (params.clone(), results.clone());
    if let Some(&idx) = sig_cache.get(&key) {
      return idx;
    }
    let idx = type_sec.len();
    type_sec.ty().function(params, results);
    sig_cache.insert(key, idx);
    idx
  };

  // Runtime function indices (fixed slots 0..16):
  // 0:  $alloc(bytes: i32) -> i32
  // 1:  $free(ptr: i32)
  // 2:  $rc_dup(ptr: i32)
  // 3:  $rc_drop_children(ptr: i32)
  // 4:  $rc_drop(ptr: i32)
  // 5:  $rc_drop_reuse(ptr: i32) -> i32
  // 6:  $alloc_reuse(reuse_ptr: i32, bytes: i32) -> i32
  // 7:  $__perceus_live_allocs() -> i32
  // 8:  $__perceus_total_allocs() -> i32
  // 9:  $__perceus_reuse_hits() -> i32
  // 10: $__perceus_heap_ptr() -> i32
  // 11: $str_from_rodata(src_addr: i32, byte_len: i32) -> i32
  // 12: $str_concat(a: i32, b: i32) -> i32
  // 13: $str_eq_borrow(a: i32, b: i32) -> i32
  // 14: $str_char_count(s: i32) -> f64
  // 15: $list_prepare_append(xs: i32, desc_id: i32) -> i32
  // 16: $list_prepare_prepend(xs: i32, desc_id: i32) -> i32
  let rt_sigs = [
    (vec![ValType::I32], vec![ValType::I32]),               // $alloc
    (vec![ValType::I32], vec![]),                           // $free
    (vec![ValType::I32], vec![]),                           // $rc_dup
    (vec![ValType::I32], vec![]),                           // $rc_drop_children
    (vec![ValType::I32], vec![]),                           // $rc_drop
    (vec![ValType::I32], vec![ValType::I32]),               // $rc_drop_reuse
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]), // $alloc_reuse
    (vec![], vec![ValType::I32]),                           // $__perceus_live_allocs
    (vec![], vec![ValType::I32]),                           // $__perceus_total_allocs
    (vec![], vec![ValType::I32]),                           // $__perceus_reuse_hits
    (vec![], vec![ValType::I32]),                           // $__perceus_heap_ptr
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]), // $str_from_rodata
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]), // $str_concat
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]), // $str_eq_borrow
    (vec![ValType::I32], vec![ValType::F64]),               // $str_char_count
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]), // $list_prepare_append
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]), // $list_prepare_prepend
  ];
  for (params, results) in rt_sigs {
    let sig_idx = intern_sig(&mut type_sec, &mut sig_cache, params, results);
    func_sec.function(sig_idx);
  }

  let mut user_fn_map: HashMap<(String, String), UserFnInfo> = HashMap::new();
  for (offset, (ns, def_name, perceus_fn)) in fn_entries.iter().enumerate() {
    let func_idx = RUNTIME_FN_COUNT + offset as u32;
    let param_types: Vec<ValType> = perceus_fn.params.iter().map(|p| wasm_val_type(p.ty.as_ref())).collect();
    let ret_type = wasm_val_type(perceus_fn.return_ty.as_ref());
    let sig_idx = intern_sig(&mut type_sec, &mut sig_cache, param_types.clone(), vec![ret_type]);
    func_sec.function(sig_idx);
    user_fn_map.insert((ns.clone(), def_name.clone()), UserFnInfo { func_idx, param_types });
  }

  // Emit runtime function bodies (0..16).
  code_sec.function(&build_rt_alloc());
  code_sec.function(&build_rt_free());
  code_sec.function(&build_rt_rc_dup());
  code_sec.function(&build_rt_rc_drop_children(&registry));
  code_sec.function(&build_rt_rc_drop());
  code_sec.function(&build_rt_rc_drop_reuse());
  code_sec.function(&build_rt_alloc_reuse());
  code_sec.function(&build_rt_getter(GLOBAL_LIVE_ALLOCS));
  code_sec.function(&build_rt_getter(GLOBAL_TOTAL_ALLOCS));
  code_sec.function(&build_rt_getter(GLOBAL_REUSE_HITS));
  code_sec.function(&build_rt_getter(GLOBAL_HEAP_PTR));
  code_sec.function(&build_rt_str_from_rodata());
  code_sec.function(&build_rt_str_concat());
  code_sec.function(&build_rt_str_eq_borrow());
  code_sec.function(&build_rt_str_char_count());
  code_sec.function(&build_rt_list_prepare_push(false));
  code_sec.function(&build_rt_list_prepare_push(true));

  // Emit user function bodies.
  for (ns, def_name, perceus_fn) in &fn_entries {
    let owner = format!("{ns}/{def_name}");
    let wasm_fn = compile_perceus_fn(&owner, perceus_fn, &registry, &user_fn_map)?;
    code_sec.function(&wasm_fn);
  }

  // Static rodata (UTF-8 string literal bytes) lives at HEAP_BASE..heap_start;
  // dynamic bump allocation begins at 8-byte aligned `heap_start`.
  let rodata_aligned = ((registry.rodata.len() as i32) + 7) & !7;
  let heap_start = HEAP_BASE + rodata_aligned;
  let required_pages = (((heap_start as u64) + 65535) >> 16).max(1);

  // Memory section.
  let mut mem_sec = MemorySection::new();
  mem_sec.memory(MemoryType {
    minimum: options.initial_memory_pages.unwrap_or(16).max(required_pages),
    maximum: None,
    memory64: false,
    shared: false,
    page_size_log2: None,
  });

  // Global section: $heap_ptr, $live_allocs, $total_allocs, $reuse_hits.
  let mut global_sec = GlobalSection::new();
  global_sec.global(
    GlobalType {
      val_type: ValType::I32,
      mutable: true,
      shared: false,
    },
    &ConstExpr::i32_const(heap_start),
  );
  for _ in 0..3 {
    global_sec.global(
      GlobalType {
        val_type: ValType::I32,
        mutable: true,
        shared: false,
      },
      &ConstExpr::i32_const(0),
    );
  }

  // Export section.
  let mut exported_names: HashSet<String> = HashSet::new();
  export_sec.export("memory", ExportKind::Memory, 0);
  exported_names.insert("memory".to_owned());

  let rt_exports = [
    ("__perceus_live_allocs", FN_LIVE_ALLOCS),
    ("__perceus_total_allocs", FN_TOTAL_ALLOCS),
    ("__perceus_reuse_hits", FN_REUSE_HITS),
    ("__perceus_heap_ptr", FN_HEAP_PTR),
    ("__perceus_rc_drop", FN_RC_DROP),
  ];
  for (name, idx) in rt_exports {
    export_sec.export(name, ExportKind::Func, idx);
    exported_names.insert(name.to_owned());
  }

  for (ns, def_name, perceus_fn) in &fn_entries {
    let info = &user_fn_map[&(ns.clone(), def_name.clone())];
    let qualified = format!("{ns}/{def_name}");
    if exported_names.insert(qualified.clone()) {
      export_sec.export(&qualified, ExportKind::Func, info.func_idx);
    }
    if let TypedExportKind::WasmExport { symbol, .. } = &perceus_fn.export_kind
      && exported_names.insert(symbol.clone())
    {
      export_sec.export(symbol, ExportKind::Func, info.func_idx);
    }
    if let Some((entry_ns, entry_def)) = &options.entry
      && entry_ns == ns
      && entry_def == def_name
      && exported_names.insert("main".to_owned())
    {
      export_sec.export("main", ExportKind::Func, info.func_idx);
    }
  }

  // Assemble the WebAssembly module.
  let mut module = Module::new();
  module.section(&type_sec);
  module.section(&func_sec);
  module.section(&mem_sec);
  module.section(&global_sec);
  module.section(&export_sec);
  module.section(&code_sec);
  if !registry.rodata.is_empty() {
    let mut data_sec = DataSection::new();
    data_sec.active(0, &ConstExpr::i32_const(HEAP_BASE), registry.rodata.iter().copied());
    module.section(&data_sec);
  }

  let bytes = module.finish();

  // Validate emitted WebAssembly bytes so we never return an invalid module.
  wasmparser::Validator::new()
    .validate_all(&bytes)
    .map_err(|err| PerceusCodegenError::new("module", format!("emitted invalid WebAssembly: {err}")))?;

  Ok(bytes)
}

// ---------------------------------------------------------------------------
// Runtime Layout Constants & Indices
// ---------------------------------------------------------------------------

/// Free-list bucket table lives at `64..576` (128 `i32` head pointers for
/// 8-byte size classes up to 1016 bytes). Heap bump allocation starts at 1024.
const FREE_LIST_TABLE_BASE: i32 = 64;
const FREE_LIST_BUCKETS: i32 = 128;
const FREE_LIST_MAX_BYTES: i32 = FREE_LIST_BUCKETS * 8;
const HEAP_BASE: i32 = 1024;
const MIN_ALLOC_BYTES: i32 = 16;

/// Built-in heap object descriptor IDs stored in `header_word1 & 0xFFFF`.
const DESC_STRING: i32 = 1;
const DESC_LIST_SCALAR: i32 = 2;
const DESC_LIST_HEAP: i32 = 3;
const FIRST_NOMINAL_DESC_ID: i32 = 16;

const GLOBAL_HEAP_PTR: u32 = 0;
const GLOBAL_LIVE_ALLOCS: u32 = 1;
const GLOBAL_TOTAL_ALLOCS: u32 = 2;
const GLOBAL_REUSE_HITS: u32 = 3;

const FN_ALLOC: u32 = 0;
const FN_FREE: u32 = 1;
const FN_RC_DUP: u32 = 2;
const FN_RC_DROP_CHILDREN: u32 = 3;
const FN_RC_DROP: u32 = 4;
const FN_RC_DROP_REUSE: u32 = 5;
const FN_ALLOC_REUSE: u32 = 6;
const FN_LIVE_ALLOCS: u32 = 7;
const FN_TOTAL_ALLOCS: u32 = 8;
const FN_REUSE_HITS: u32 = 9;
const FN_HEAP_PTR: u32 = 10;
const FN_STR_FROM_RODATA: u32 = 11;
const FN_STR_CONCAT: u32 = 12;
const FN_STR_EQ_BORROW: u32 = 13;
const FN_STR_CHAR_COUNT: u32 = 14;
const FN_LIST_PREPARE_APPEND: u32 = 15;
const FN_LIST_PREPARE_PREPEND: u32 = 16;
const RUNTIME_FN_COUNT: u32 = 17;

fn mem_u8(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 0,
    memory_index: 0,
  }
}

fn mem_i32(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 2,
    memory_index: 0,
  }
}

fn mem_f64(offset: u64) -> MemArg {
  MemArg {
    offset,
    align: 3,
    memory_index: 0,
  }
}

// ---------------------------------------------------------------------------
// Type Mapping & Nominal Layout Registry
// ---------------------------------------------------------------------------

fn wasm_val_type(ty: &CalcitTypeAnnotation) -> ValType {
  match ty {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => ValType::F64,
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref())
      .map(|resolved| wasm_val_type(resolved.as_ref()))
      .unwrap_or(ValType::I32),
    _ => ValType::I32,
  }
}

#[derive(Clone, Debug)]
struct UserFnInfo {
  func_idx: u32,
  param_types: Vec<ValType>,
}

#[derive(Clone, Debug)]
struct StructFieldLayout {
  tag: EdnTag,
  val_type: ValType,
  ownership: RcOwnershipClass,
}

#[derive(Clone, Debug)]
struct StructLayout {
  desc_id: i32,
  fields: Vec<StructFieldLayout>,
  total_bytes: i32,
  kind_and_size: i32,
}

impl StructLayout {
  fn has_heap_fields(&self) -> bool {
    self.fields.iter().any(|f| f.ownership.is_heap_managed())
  }

  fn field_offset(index: usize) -> u64 {
    8 + (index as u64) * 8
  }

  fn resolve_field_index(&self, field: &EdnTag, hint: Option<usize>) -> Option<usize> {
    if let Some(idx) = hint
      && self.fields.get(idx).is_some_and(|f| &f.tag == field)
    {
      return Some(idx);
    }
    self.fields.iter().position(|f| &f.tag == field)
  }
}

#[derive(Clone, Debug)]
struct EnumVariantLayout {
  tag: EdnTag,
  payloads: Vec<(ValType, RcOwnershipClass)>,
}

#[derive(Clone, Debug)]
struct EnumLayout {
  desc_id: i32,
  variants: Vec<EnumVariantLayout>,
  total_bytes: i32,
  kind_and_size: i32,
}

impl EnumLayout {
  fn has_heap_payloads(&self) -> bool {
    self
      .variants
      .iter()
      .any(|v| v.payloads.iter().any(|(_, own)| own.is_heap_managed()))
  }

  fn payload_offset(index: usize) -> u64 {
    16 + (index as u64) * 8
  }

  fn resolve_variant_index(&self, tag: &EdnTag, hint: Option<usize>) -> Option<usize> {
    if let Some(idx) = hint
      && self.variants.get(idx).is_some_and(|v| &v.tag == tag)
    {
      return Some(idx);
    }
    self.variants.iter().position(|v| &v.tag == tag)
  }
}

#[derive(Clone, Debug)]
struct StructFieldTemplate {
  tag: EdnTag,
  ty: Arc<CalcitTypeAnnotation>,
}

#[derive(Clone, Debug)]
struct StructTemplate {
  base_key: String,
  generics: Vec<Arc<str>>,
  fields: Vec<StructFieldTemplate>,
}

impl StructTemplate {
  fn from_def(def: &CalcitStructDef) -> Self {
    let base_key = def.definition_ref.as_deref().unwrap_or_else(|| def.name.ref_str()).to_owned();
    let fields = def
      .fields
      .iter()
      .enumerate()
      .map(|(i, tag)| StructFieldTemplate {
        tag: tag.clone(),
        ty: def
          .field_types
          .get(i)
          .cloned()
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic)),
      })
      .collect();
    Self {
      base_key,
      generics: def.generics.as_ref().clone(),
      fields,
    }
  }
}

#[derive(Clone, Debug)]
struct EnumVariantTemplate {
  tag: EdnTag,
  payload_types: Vec<Arc<CalcitTypeAnnotation>>,
}

#[derive(Clone, Debug)]
struct EnumTemplate {
  base_key: String,
  generics: Vec<Arc<str>>,
  variants: Vec<EnumVariantTemplate>,
}

impl EnumTemplate {
  fn from_def(def: &CalcitEnumDef) -> Self {
    let raw_base = def.definition_ref().map(|s| s.as_ref()).unwrap_or_else(|| def.name().ref_str());
    let variant_names: Vec<&str> = def.variants().iter().map(|v| v.tag.ref_str()).collect();
    let base_key = if matches!(raw_base, "Option" | "calcit.core/Option") && variant_names == ["some", "none"] {
      "calcit.core/Option".to_owned()
    } else if matches!(raw_base, "Result" | "calcit.core/Result") && variant_names == ["ok", "err"] {
      "calcit.core/Result".to_owned()
    } else {
      raw_base.to_owned()
    };
    let variants = def
      .variants()
      .iter()
      .map(|v| EnumVariantTemplate {
        tag: v.tag.clone(),
        payload_types: v.payload_types.to_vec(),
      })
      .collect();
    Self {
      base_key,
      generics: def.generics().to_vec(),
      variants,
    }
  }

  fn builtin_option() -> Self {
    let t_var: Arc<str> = Arc::from("T");
    Self {
      base_key: "calcit.core/Option".to_owned(),
      generics: vec![t_var.clone()],
      variants: vec![
        EnumVariantTemplate {
          tag: EdnTag::new("some"),
          payload_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(t_var))],
        },
        EnumVariantTemplate {
          tag: EdnTag::new("none"),
          payload_types: Vec::new(),
        },
      ],
    }
  }

  fn builtin_result() -> Self {
    let t_var: Arc<str> = Arc::from("T");
    let e_var: Arc<str> = Arc::from("E");
    Self {
      base_key: "calcit.core/Result".to_owned(),
      generics: vec![t_var.clone(), e_var.clone()],
      variants: vec![
        EnumVariantTemplate {
          tag: EdnTag::new("ok"),
          payload_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(t_var))],
        },
        EnumVariantTemplate {
          tag: EdnTag::new("err"),
          payload_types: vec![Arc::new(CalcitTypeAnnotation::TypeVar(e_var))],
        },
      ],
    }
  }
}

fn extract_applied_type_args(ty: &CalcitTypeAnnotation) -> Vec<Arc<CalcitTypeAnnotation>> {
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

fn extract_list_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::List(elem) => Some(elem.clone()),
    CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned(),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref()).and_then(|r| extract_list_elem_type(r.as_ref())),
    _ => None,
  }
}

fn merge_type_arg_slices(a_args: &[Arc<CalcitTypeAnnotation>], b_args: &[Arc<CalcitTypeAnnotation>]) -> Vec<Arc<CalcitTypeAnnotation>> {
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
fn merge_type_evidence(lhs: &Arc<CalcitTypeAnnotation>, rhs: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match (lhs.as_ref(), rhs.as_ref()) {
    (CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_), _) => rhs.clone(),
    (_, CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_)) => lhs.clone(),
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
    (
      CalcitTypeAnnotation::TypeRef(name, a_args),
      CalcitTypeAnnotation::TypeRef(_, b_args) | CalcitTypeAnnotation::Enum(_, b_args) | CalcitTypeAnnotation::Struct(_, b_args),
    ) => Arc::new(CalcitTypeAnnotation::TypeRef(
      name.clone(),
      Arc::new(merge_type_arg_slices(a_args, b_args)),
    )),
    _ => lhs.clone(),
  }
}

fn contains_incomplete_type_slot(ty: &CalcitTypeAnnotation) -> bool {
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
    _ => false,
  }
}

type LocalEffTypeMap = HashMap<PerceusLocal, Vec<Arc<CalcitTypeAnnotation>>>;

fn effective_ownership(raw: RcOwnershipClass, eff_ty: &CalcitTypeAnnotation) -> RcOwnershipClass {
  if raw.is_heap_managed() {
    RcOwnershipClass::HeapManaged
  } else {
    classify_ownership(eff_ty)
  }
}

fn is_result_type_annotation(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, _) => matches!(name.trim_start_matches('\''), "calcit.core/Result" | "Result"),
    CalcitTypeAnnotation::Enum(def, _) | CalcitTypeAnnotation::EnumValue(def) => {
      matches!(def.name().ref_str(), "calcit.core/Result" | "Result")
    }
    _ => false,
  }
}

fn resolve_enum_variant_payload_type(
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
    CalcitTypeAnnotation::Enum(d, _) | CalcitTypeAnnotation::EnumValue(d) => Some(d.clone()),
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

/// Resolve concrete expression type when an `If`/`Match` branch has an unconstructed
/// `Never` slot (e.g. `(if flag None (Some 12))`, `(if flag ([]) ([] |a))`, `(let? ...)`)
/// or an inline generic call carries an uninstantiated `TypeVar`.
fn resolve_effective_expr_type(expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) -> Arc<CalcitTypeAnnotation> {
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
    PerceusExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == "calcit.core" => match callee_def.as_ref() {
      "option:unwrap-or" | "result:unwrap-or" => {
        let recv_payload = args.first().and_then(|r| {
          extract_applied_type_args(resolve_effective_expr_type(r, local_types).as_ref())
            .into_iter()
            .next()
        });
        let def_ty = args.get(1).map(|d| resolve_effective_expr_type(d, local_types));
        match (recv_payload, def_ty) {
          (Some(a), Some(b)) => merge_type_evidence(&a, &b),
          (Some(a), None) => a,
          (None, Some(b)) => b,
          (None, None) => expr.ty.clone(),
        }
      }
      "option:unwrap" | "result:unwrap" => args
        .first()
        .and_then(|r| {
          extract_applied_type_args(resolve_effective_expr_type(r, local_types).as_ref())
            .into_iter()
            .next()
        })
        .unwrap_or_else(|| expr.ty.clone()),
      "nth" | "get" | "first" | "last" => args
        .first()
        .and_then(|xs| extract_list_elem_type(resolve_effective_expr_type(xs, local_types).as_ref()))
        .map(|et| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![et]))))
        .unwrap_or_else(|| expr.ty.clone()),
      "append" | "prepend" => {
        let xs_elem = args
          .first()
          .and_then(|xs| extract_list_elem_type(resolve_effective_expr_type(xs, local_types).as_ref()));
        let item_ty = args.get(1).map(|it| resolve_effective_expr_type(it, local_types));
        let merged_elem = match (xs_elem, item_ty) {
          (Some(a), Some(b)) => Some(merge_type_evidence(&a, &b)),
          (Some(a), None) => Some(a),
          (None, Some(b)) => Some(b),
          (None, None) => None,
        };
        merged_elem
          .map(|et| Arc::new(CalcitTypeAnnotation::List(et)))
          .unwrap_or_else(|| expr.ty.clone())
      }
      _ => expr.ty.clone(),
    },
    PerceusExprKind::CallMethod { receiver, method, args } => {
      let recv_eff = resolve_effective_expr_type(receiver, local_types);
      match method.as_ref() {
        "unwrap-or" => {
          let recv_payload = extract_applied_type_args(recv_eff.as_ref()).into_iter().next();
          let def_ty = args.first().map(|d| resolve_effective_expr_type(d, local_types));
          match (recv_payload, def_ty) {
            (Some(a), Some(b)) => merge_type_evidence(&a, &b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => expr.ty.clone(),
          }
        }
        "unwrap" => extract_applied_type_args(recv_eff.as_ref())
          .into_iter()
          .next()
          .unwrap_or_else(|| expr.ty.clone()),
        "get" | "first" | "last" => extract_list_elem_type(recv_eff.as_ref())
          .map(|et| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![et]))))
          .unwrap_or_else(|| expr.ty.clone()),
        "append" | "prepend" => {
          let xs_elem = extract_list_elem_type(recv_eff.as_ref());
          let item_ty = args.first().map(|it| resolve_effective_expr_type(it, local_types));
          let merged_elem = match (xs_elem, item_ty) {
            (Some(a), Some(b)) => Some(merge_type_evidence(&a, &b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
          };
          merged_elem
            .map(|et| Arc::new(CalcitTypeAnnotation::List(et)))
            .unwrap_or_else(|| expr.ty.clone())
        }
        _ => expr.ty.clone(),
      }
    }
    PerceusExprKind::CallProc { proc, args } => match proc {
      CalcitProc::List => {
        let mut elem_acc = Arc::new(CalcitTypeAnnotation::Never);
        for a in args {
          let a_ty = resolve_effective_expr_type(a, local_types);
          elem_acc = merge_type_evidence(&elem_acc, &a_ty);
        }
        Arc::new(CalcitTypeAnnotation::List(elem_acc))
      }
      CalcitProc::Append | CalcitProc::Prepend | CalcitProc::NativeListAppend | CalcitProc::NativeListPrepend => {
        let xs_elem = args
          .first()
          .and_then(|xs| extract_list_elem_type(resolve_effective_expr_type(xs, local_types).as_ref()));
        let item_ty = args.get(1).map(|it| resolve_effective_expr_type(it, local_types));
        let merged_elem = match (xs_elem, item_ty) {
          (Some(a), Some(b)) => Some(merge_type_evidence(&a, &b)),
          (Some(a), None) => Some(a),
          (None, Some(b)) => Some(b),
          (None, None) => None,
        };
        merged_elem
          .map(|et| Arc::new(CalcitTypeAnnotation::List(et)))
          .unwrap_or_else(|| expr.ty.clone())
      }
      CalcitProc::NativeListNth => args
        .first()
        .and_then(|xs| extract_list_elem_type(resolve_effective_expr_type(xs, local_types).as_ref()))
        .unwrap_or_else(|| expr.ty.clone()),
      CalcitProc::NativeListRest => args
        .first()
        .and_then(|xs| extract_list_elem_type(resolve_effective_expr_type(xs, local_types).as_ref()))
        .map(|et| Arc::new(CalcitTypeAnnotation::List(et)))
        .unwrap_or_else(|| expr.ty.clone()),
      CalcitProc::NativeListFirst | CalcitProc::NativeListLast => args
        .first()
        .and_then(|xs| extract_list_elem_type(resolve_effective_expr_type(xs, local_types).as_ref()))
        .map(|et| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![et]))))
        .unwrap_or_else(|| expr.ty.clone()),
      _ => expr.ty.clone(),
    },
    _ => expr.ty.clone(),
  };
  merge_type_evidence(&expr.ty, &synthesized)
}

fn slot_sig_token(vt: ValType, own: RcOwnershipClass) -> &'static str {
  match (vt, own.is_heap_managed()) {
    (ValType::F64, false) => "f64s",
    (ValType::F64, true) => "f64h",
    (_, false) => "i32s",
    (_, true) => "i32h",
  }
}

type StructFieldOverrides<'a> = &'a [(EdnTag, ValType, RcOwnershipClass)];
type EnumVariantOverride<'a> = (&'a EdnTag, Option<usize>, &'a [(ValType, RcOwnershipClass)]);

#[derive(Default)]
struct TypeRegistry {
  next_desc_id: i32,
  named_structs: HashMap<String, Arc<CalcitStructDef>>,
  named_enums: HashMap<String, Arc<CalcitEnumDef>>,
  struct_keys: BTreeMap<String, usize>,
  structs: Vec<StructLayout>,
  enum_keys: BTreeMap<String, usize>,
  enums: Vec<EnumLayout>,
  tag_ids: BTreeMap<String, i32>,
  rodata: Vec<u8>,
  string_pool: HashMap<Vec<u8>, (i32, i32)>,
  uses_heap_list: bool,
}

impl TypeRegistry {
  fn alloc_desc_id(&mut self) -> i32 {
    if self.next_desc_id < FIRST_NOMINAL_DESC_ID {
      self.next_desc_id = FIRST_NOMINAL_DESC_ID;
    } else {
      self.next_desc_id += 1;
    }
    self.next_desc_id
  }

  fn intern_tag(&mut self, tag: &EdnTag) -> i32 {
    let key = tag.ref_str().to_owned();
    if let Some(&id) = self.tag_ids.get(&key) {
      return id;
    }
    let id = (self.tag_ids.len() + 1) as i32;
    self.tag_ids.insert(key, id);
    id
  }

  fn intern_string(&mut self, bytes: &[u8]) -> (i32, i32) {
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

  fn lookup_string(&self, bytes: &[u8]) -> (i32, i32) {
    if bytes.is_empty() {
      return (HEAP_BASE, 0);
    }
    self.string_pool.get(bytes).copied().unwrap_or((HEAP_BASE, 0))
  }

  fn resolve_struct_template(&self, struct_def: Option<&Arc<CalcitStructDef>>, ty: &CalcitTypeAnnotation) -> Option<StructTemplate> {
    if let Some(def) = struct_def {
      return Some(StructTemplate::from_def(def));
    }
    if let Some(def) = ty.resolve_to_struct() {
      return Some(StructTemplate::from_def(&def));
    }
    match ty {
      CalcitTypeAnnotation::TypeRef(name, _) => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some(def) = self.named_structs.get(stripped) {
          return Some(StructTemplate::from_def(def));
        }
        if let Some((_, short)) = stripped.rsplit_once('/')
          && let Some(def) = self.named_structs.get(short)
        {
          return Some(StructTemplate::from_def(def));
        }
        None
      }
      CalcitTypeAnnotation::TypeSlot(slot) => {
        resolve_type_slot(slot.as_ref()).and_then(|resolved| self.resolve_struct_template(None, resolved.as_ref()))
      }
      _ => None,
    }
  }

  fn resolve_enum_template(&self, enum_def: Option<&Arc<CalcitEnumDef>>, ty: &CalcitTypeAnnotation) -> Option<EnumTemplate> {
    if let Some(def) = enum_def {
      return Some(EnumTemplate::from_def(def));
    }
    if let Some(def) = ty.resolve_to_enum() {
      return Some(EnumTemplate::from_def(&def));
    }
    match ty {
      CalcitTypeAnnotation::TypeRef(name, _) => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some(def) = self.named_enums.get(stripped) {
          return Some(EnumTemplate::from_def(def));
        }
        if let Some((_, short)) = stripped.rsplit_once('/')
          && let Some(def) = self.named_enums.get(short)
        {
          return Some(EnumTemplate::from_def(def));
        }
        match stripped {
          "calcit.core/Option" | "Option" => Some(EnumTemplate::builtin_option()),
          "calcit.core/Result" | "Result" => Some(EnumTemplate::builtin_result()),
          _ => None,
        }
      }
      CalcitTypeAnnotation::TypeSlot(slot) => {
        resolve_type_slot(slot.as_ref()).and_then(|resolved| self.resolve_enum_template(None, resolved.as_ref()))
      }
      _ => None,
    }
  }

  fn compute_struct_spec(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<(String, Vec<StructFieldLayout>)> {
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
        StructFieldLayout {
          tag: f.tag.clone(),
          val_type: wasm_val_type(inst.as_ref()),
          ownership: classify_ownership(inst.as_ref()),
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
    Some((key, fields))
  }

  fn compute_enum_spec(
    &self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<(String, Vec<EnumVariantLayout>)> {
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
        let payloads = v
          .payload_types
          .iter()
          .map(|pt| {
            let inst = if bindings.is_empty() {
              pt.clone()
            } else {
              pt.substitute_type_vars(&bindings)
            };
            (wasm_val_type(inst.as_ref()), classify_ownership(inst.as_ref()))
          })
          .collect();
        EnumVariantLayout {
          tag: v.tag.clone(),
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
        variants[idx].payloads = ov_payloads.to_vec();
      }
    }
    let var_sigs: Vec<String> = variants
      .iter()
      .map(|v| {
        let p_sigs: Vec<&str> = v.payloads.iter().map(|&(vt, own)| slot_sig_token(vt, own)).collect();
        format!("{}({})", v.tag.ref_str(), p_sigs.join("+"))
      })
      .collect();
    let key = format!("enum:{}:{}", tmpl.base_key, var_sigs.join(","));
    Some((key, variants))
  }

  fn register_struct_spec(
    &mut self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<usize> {
    let (key, fields) = self.compute_struct_spec(struct_def, ty, overrides)?;
    if let Some(&idx) = self.struct_keys.get(&key) {
      return Some(idx);
    }
    let desc_id = self.alloc_desc_id();
    let total_bytes = (8 + (fields.len() as i32) * 8).max(MIN_ALLOC_BYTES);
    let size_tag = total_bytes.min(FREE_LIST_MAX_BYTES);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);
    let idx = self.structs.len();
    self.structs.push(StructLayout {
      desc_id,
      fields,
      total_bytes,
      kind_and_size,
    });
    self.struct_keys.insert(key, idx);
    Some(idx)
  }

  fn register_enum_spec(
    &mut self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<usize> {
    let (key, variants) = self.compute_enum_spec(enum_def, ty, variant_override)?;
    if let Some(&idx) = self.enum_keys.get(&key) {
      return Some(idx);
    }
    let desc_id = self.alloc_desc_id();
    let max_arity = variants.iter().map(|v| v.payloads.len()).max().unwrap_or(0);
    let total_bytes = (16 + (max_arity as i32) * 8).max(MIN_ALLOC_BYTES);
    let size_tag = total_bytes.min(FREE_LIST_MAX_BYTES);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);
    let idx = self.enums.len();
    self.enums.push(EnumLayout {
      desc_id,
      variants,
      total_bytes,
      kind_and_size,
    });
    self.enum_keys.insert(key, idx);
    Some(idx)
  }

  fn lookup_struct_spec(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Option<&StructLayout> {
    let (key, _) = self.compute_struct_spec(struct_def, ty, overrides)?;
    self.struct_keys.get(&key).map(|&idx| &self.structs[idx])
  }

  fn lookup_enum_spec(
    &self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Option<&EnumLayout> {
    let (key, _) = self.compute_enum_spec(enum_def, ty, variant_override)?;
    self.enum_keys.get(&key).map(|&idx| &self.enums[idx])
  }

  fn collect_program(&mut self, program: &PerceusProgram) {
    // Pass 1: index all nominal StructDef / EnumDef entries by short and qualified names.
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        match &def.kind {
          PerceusDefKind::StructDef(s) => {
            self.named_structs.insert(format!("{ns}/{def_name}"), s.clone());
            self.named_structs.entry(def_name.to_string()).or_insert_with(|| s.clone());
          }
          PerceusDefKind::EnumDef(e) => {
            self.named_enums.insert(format!("{ns}/{def_name}"), e.clone());
            self.named_enums.entry(def_name.to_string()).or_insert_with(|| e.clone());
          }
          _ => {}
        }
      }
    }

    // Pass 2: collect concrete layouts, tags, and UTF-8 string literals.
    for module in program.modules.values() {
      for def in module.defs.values() {
        self.collect_type(def.schema.as_ref());
        match &def.kind {
          PerceusDefKind::StructDef(s) => {
            let dummy_ty = CalcitTypeAnnotation::StructValue(s.clone());
            self.register_struct_spec(Some(s), &dummy_ty, None);
          }
          PerceusDefKind::EnumDef(e) => {
            let dummy_ty = CalcitTypeAnnotation::EnumValue(e.clone());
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
              self.collect_expr(expr, &mut local_types);
            }
          }
          PerceusDefKind::Const(e) => {
            let mut local_types = LocalEffTypeMap::new();
            self.collect_expr(e, &mut local_types);
          }
          PerceusDefKind::GlobalRef { init, value_ty } => {
            self.collect_type(value_ty.as_ref());
            let mut local_types = LocalEffTypeMap::new();
            self.collect_expr(init, &mut local_types);
          }
          PerceusDefKind::TraitDef(_) => {}
          PerceusDefKind::ImplDef(impl_def) => {
            for (_, e) in &impl_def.methods {
              let mut local_types = LocalEffTypeMap::new();
              self.collect_expr(e, &mut local_types);
            }
          }
        }
      }
    }
  }

  fn collect_type(&mut self, ty: &CalcitTypeAnnotation) {
    match ty {
      CalcitTypeAnnotation::List(elem) => {
        if classify_ownership(elem.as_ref()).is_heap_managed() {
          self.uses_heap_list = true;
        }
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Set(elem)
      | CalcitTypeAnnotation::Ref(elem, _)
      | CalcitTypeAnnotation::Nullable(elem, _)
      | CalcitTypeAnnotation::Variadic(elem) => {
        self.collect_type(elem.as_ref());
      }
      CalcitTypeAnnotation::Map(k, v) => {
        self.collect_type(k.as_ref());
        self.collect_type(v.as_ref());
      }
      CalcitTypeAnnotation::Tuple(items)
      | CalcitTypeAnnotation::TypeRef(_, items)
      | CalcitTypeAnnotation::Struct(_, items)
      | CalcitTypeAnnotation::Enum(_, items) => {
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
      _ => {}
    }

    if let Some(tmpl) = self.resolve_struct_template(None, ty) {
      self.register_struct_spec(None, ty, None);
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

    if let Some(tmpl) = self.resolve_enum_template(None, ty) {
      self.register_enum_spec(None, ty, None);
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

  fn collect_option_for_elem(&mut self, elem_ty: Arc<CalcitTypeAnnotation>) {
    let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem_ty]));
    self.collect_type(&opt_ty);
  }

  fn collect_expr(&mut self, expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) {
    self.collect_type(expr.ty.as_ref());
    let eff_expr_ty = resolve_effective_expr_type(expr, local_types);
    if !Arc::ptr_eq(&eff_expr_ty, &expr.ty) {
      self.collect_type(eff_expr_ty.as_ref());
    }
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Tag(tag)) => {
        self.intern_tag(tag);
      }
      PerceusExprKind::Literal(TypedLiteral::Str(s)) => {
        self.intern_string(s.as_bytes());
      }
      PerceusExprKind::Literal(_)
      | PerceusExprKind::Local { .. }
      | PerceusExprKind::GlobalRef { .. }
      | PerceusExprKind::TypeValue(_)
      | PerceusExprKind::Opaque(_) => {}
      PerceusExprKind::Dup { ty, body, .. } | PerceusExprKind::Drop { ty, body, .. } | PerceusExprKind::DropReuse { ty, body, .. } => {
        self.collect_type(ty.as_ref());
        self.collect_expr(body, local_types);
      }
      PerceusExprKind::ReuseAlloc { layout, kind, .. } => {
        let layout_ty = match layout {
          ReuseLayout::Struct { struct_def, ty } => {
            self.register_struct_spec(struct_def.as_ref(), ty.as_ref(), None);
            self.collect_type(ty.as_ref());
            ty.as_ref()
          }
          ReuseLayout::Enum { enum_def, ty, .. } => {
            self.register_enum_spec(enum_def.as_ref(), ty.as_ref(), None);
            self.collect_type(ty.as_ref());
            ty.as_ref()
          }
        };
        match kind {
          ReuseAllocKind::StructUpdate { updates } => {
            for u in updates {
              self.collect_expr(&u.value, local_types);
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
              self.collect_expr(v, local_types);
            }
          }
          ReuseAllocKind::EnumConstruct {
            enum_def,
            variant,
            variant_index,
            payloads,
          } => {
            let actual: Vec<(ValType, RcOwnershipClass)> = payloads
              .iter()
              .map(|p| {
                let p_eff = resolve_effective_expr_type(p, local_types);
                (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
              })
              .collect();
            self.register_enum_spec(enum_def.as_ref(), layout_ty, Some((variant, *variant_index, &actual)));
            for p in payloads {
              self.collect_expr(p, local_types);
            }
          }
        }
      }
      PerceusExprKind::Let { binding, init, body } => {
        let init_eff = resolve_effective_expr_type(init, local_types);
        let bind_eff = merge_type_evidence(&binding.ty, &init_eff);
        self.collect_type(binding.ty.as_ref());
        self.collect_type(bind_eff.as_ref());
        self.collect_expr(init, local_types);
        let local_key = binding.local();
        local_types.entry(local_key.clone()).or_default().push(bind_eff);
        for e in body {
          self.collect_expr(e, local_types);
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
        self.collect_expr(cond, local_types);
        self.collect_expr(then_branch, local_types);
        self.collect_expr(else_branch, local_types);
      }
      PerceusExprKind::Recur(args) | PerceusExprKind::Do(args) => {
        for a in args {
          self.collect_expr(a, local_types);
        }
      }
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if callee_ns.as_ref() == "calcit.core" {
          if matches!(callee_def.as_ref(), "nth" | "first" | "last" | "get")
            && let Some(elem_ty) = args
              .first()
              .and_then(|a| extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()))
          {
            self.collect_option_for_elem(elem_ty);
          }
          if matches!(callee_def.as_ref(), "append" | "prepend")
            && args.get(1).is_some_and(|a| {
              let a_eff = resolve_effective_expr_type(a, local_types);
              effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
            })
          {
            self.uses_heap_list = true;
          }
        }
        for a in args {
          self.collect_expr(a, local_types);
        }
      }
      PerceusExprKind::CallProc { proc, args } => {
        match proc {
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
          CalcitProc::NativeListFirst | CalcitProc::NativeListLast | CalcitProc::NativeListNth => {
            if let Some(elem_ty) = args
              .first()
              .and_then(|a| extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()))
            {
              self.collect_option_for_elem(elem_ty);
            }
          }
          _ => {}
        }
        for a in args {
          self.collect_expr(a, local_types);
        }
      }
      PerceusExprKind::CallMethod { receiver, method, args } => {
        let recv_eff = resolve_effective_expr_type(receiver, local_types);
        if matches!(method.as_ref(), "append" | "prepend")
          && args.first().is_some_and(|a| {
            let a_eff = resolve_effective_expr_type(a, local_types);
            effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_list = true;
        }
        if matches!(method.as_ref(), "get" | "first" | "last")
          && let Some(elem_ty) = extract_list_elem_type(recv_eff.as_ref())
        {
          self.collect_option_for_elem(elem_ty);
        }
        self.collect_expr(receiver, local_types);
        for a in args {
          self.collect_expr(a, local_types);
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
          self.collect_expr(e, local_types);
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
          self.collect_expr(v, local_types);
        }
      }
      PerceusExprKind::StructFieldGet { target, .. } => {
        let target_eff = resolve_effective_expr_type(target, local_types);
        self.register_struct_spec(None, target_eff.as_ref(), None);
        self.collect_expr(target, local_types);
      }
      PerceusExprKind::StructFieldUpdate { target, updates } => {
        let target_eff = resolve_effective_expr_type(target, local_types);
        self.register_struct_spec(None, target_eff.as_ref(), None);
        self.register_struct_spec(None, eff_expr_ty.as_ref(), None);
        self.collect_expr(target, local_types);
        for u in updates {
          self.collect_expr(&u.value, local_types);
        }
      }
      PerceusExprKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        let actual: Vec<(ValType, RcOwnershipClass)> = payloads
          .iter()
          .map(|p| {
            let p_eff = resolve_effective_expr_type(p, local_types);
            (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
          })
          .collect();
        self.register_enum_spec(enum_def.as_ref(), eff_expr_ty.as_ref(), Some((variant, *variant_index, &actual)));
        for p in payloads {
          self.collect_expr(p, local_types);
        }
      }
      PerceusExprKind::Match { scrutinee, enum_def, arms } => {
        let scrut_eff = resolve_effective_expr_type(scrutinee, local_types);
        self.register_enum_spec(enum_def.as_ref(), scrut_eff.as_ref(), None);
        self.collect_expr(scrutinee, local_types);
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
          self.collect_expr(&arm.body, local_types);
          for key in bound_keys {
            if let Some(stack) = local_types.get_mut(&key) {
              stack.pop();
            }
          }
        }
      }
      _ => {}
    }
  }
}

// ---------------------------------------------------------------------------
// Runtime Helper Function Builders
// ---------------------------------------------------------------------------

/// `$alloc(bytes: i32) -> i32`:
/// Aligns `bytes` to 8 bytes (min 16), pops from the size-class free list when
/// available, or bump-allocates (growing linear memory on demand).
/// Initializes `rc = 1` and increments `$live_allocs` and `$total_allocs`.
fn build_rt_alloc() -> Function {
  // Param 0: bytes (i32)
  // Local 1: bucket (i32)
  // Local 2: head_addr (i32)
  // Local 3: ptr (i32)
  // Local 4: new_end (i32)
  // Local 5: cur_bytes (i32)
  let mut f = Function::new([(5, ValType::I32)]);

  // bytes = (bytes + 7) & !7
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(7));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(0));

  // if bytes < MIN_ALLOC_BYTES { bytes = MIN_ALLOC_BYTES }
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
  f.instruction(&Instruction::I32LtS);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
  f.instruction(&Instruction::LocalSet(0));
  f.instruction(&Instruction::End);

  // bucket = bytes >> 3
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32ShrU);
  f.instruction(&Instruction::LocalSet(1));

  // Try free list when bucket < FREE_LIST_BUCKETS.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(FREE_LIST_BUCKETS));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // head_addr = FREE_LIST_TABLE_BASE + (bucket << 2)
    f.instruction(&Instruction::I32Const(FREE_LIST_TABLE_BASE));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(2));

    // ptr = load_i32(head_addr)
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // Pop free list head: store_i32(head_addr, load_i32(ptr))
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      // Initialize rc = 1
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      // live_allocs += 1; total_allocs += 1
      emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
      emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // Bump-allocate from $heap_ptr.
  f.instruction(&Instruction::GlobalGet(GLOBAL_HEAP_PTR));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(4));

  // cur_bytes = memory.size << 16
  f.instruction(&Instruction::MemorySize(0));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalSet(5));

  // Grow memory if new_end > cur_bytes.
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // needed_pages = ((new_end - cur_bytes) + 65535) >> 16
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Const(65535));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32ShrU);
    f.instruction(&Instruction::MemoryGrow(0));
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // Advance $heap_ptr.
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::GlobalSet(GLOBAL_HEAP_PTR));

  // Initialize rc = 1.
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Store(mem_i32(0)));

  emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
  emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}

/// `$free(ptr: i32)`:
/// Pushes `ptr` onto the size-class free list (read from header's `kind_and_size`)
/// and decrements `$live_allocs`.
fn build_rt_free() -> Function {
  // Param 0: ptr (i32)
  // Local 1: bucket (i32)
  // Local 2: head_addr (i32)
  let mut f = Function::new([(2, ValType::I32)]);

  // bucket = ((load_i32(ptr + 4) >> 16) & 0xFFFF) >> 3
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32ShrU);
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32ShrU);
  f.instruction(&Instruction::LocalTee(1));

  f.instruction(&Instruction::I32Const(FREE_LIST_BUCKETS));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // head_addr = FREE_LIST_TABLE_BASE + (bucket << 2)
    f.instruction(&Instruction::I32Const(FREE_LIST_TABLE_BASE));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));

    // store_i32(ptr, load_i32(head_addr))
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    // store_i32(head_addr, ptr)
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Store(mem_i32(0)));
  }
  f.instruction(&Instruction::End);

  // live_allocs -= 1
  f.instruction(&Instruction::GlobalGet(GLOBAL_LIVE_ALLOCS));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::GlobalSet(GLOBAL_LIVE_ALLOCS));

  f.instruction(&Instruction::End);
  f
}

/// `$rc_dup(ptr: i32)`: increments `rc` if `ptr != 0`.
fn build_rt_rc_dup() -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(0)));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

/// `$rc_drop_children(ptr: i32)`:
/// Dispatches on the object's `desc_id` (`load_i32(ptr + 4) & 0xFFFF`) and
/// recursively calls `$rc_drop` on all heap-managed child fields, enum payloads,
/// or `List<T>` heap elements.
fn build_rt_rc_drop_children(registry: &TypeRegistry) -> Function {
  let needs_struct_drop = registry.structs.iter().any(StructLayout::has_heap_fields);
  let needs_enum_drop = registry.enums.iter().any(EnumLayout::has_heap_payloads);
  let needs_list_drop = registry.uses_heap_list;
  if !needs_struct_drop && !needs_enum_drop && !needs_list_drop {
    let mut f = Function::new([]);
    f.instruction(&Instruction::End);
    return f;
  }

  // Param 0: ptr (i32)
  // Local 1: desc_id (i32)
  // Local 2: idx_or_variant (i32)
  // Local 3: len (i32)
  let mut f = Function::new([(3, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(1));

  if needs_list_drop {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // len = load_i32(ptr + 8); idx = 0
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(2));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::Call(FN_RC_DROP));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  for layout in &registry.structs {
    if !layout.has_heap_fields() {
      continue;
    }
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(layout.desc_id));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    for (idx, field) in layout.fields.iter().enumerate() {
      if field.ownership.is_heap_managed() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(StructLayout::field_offset(idx))));
        f.instruction(&Instruction::Call(FN_RC_DROP));
      }
    }
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }

  for layout in &registry.enums {
    if !layout.has_heap_payloads() {
      continue;
    }
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(layout.desc_id));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(2));
    for (v_idx, variant) in layout.variants.iter().enumerate() {
      if !variant.payloads.iter().any(|(_, own)| own.is_heap_managed()) {
        continue;
      }
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_idx as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      for (p_idx, (_, own)) in variant.payloads.iter().enumerate() {
        if own.is_heap_managed() {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(p_idx))));
          f.instruction(&Instruction::Call(FN_RC_DROP));
        }
      }
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }

  f.instruction(&Instruction::End);
  f
}

/// `$rc_drop(ptr: i32)`:
/// Decrements `rc`; when `rc` reaches 0, recursively drops heap children and
/// returns the cell to the free list.
fn build_rt_rc_drop() -> Function {
  // Param 0: ptr (i32)
  // Local 1: rc (i32)
  let mut f = Function::new([(1, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32GtS);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Store(mem_i32(0)));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_RC_DROP_CHILDREN));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_FREE));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::End);
  f
}

/// `$rc_drop_reuse(ptr: i32) -> i32`:
/// If `rc == 1`, keeps `rc == 1` and returns `ptr` for immediate in-place reuse.
/// If `rc > 1`, decrements `rc` and returns `0` so `ReuseAlloc` allocates fresh memory.
fn build_rt_rc_drop_reuse() -> Function {
  // Param 0: ptr (i32)
  // Local 1: rc (i32)
  let mut f = Function::new([(1, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared (rc > 1): decrement rc and return null reuse token.
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::I32Store(mem_i32(0)));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  f
}

/// `$alloc_reuse(reuse_ptr: i32, bytes: i32) -> i32`:
/// Reuses `reuse_ptr` (incrementing `$reuse_hits`) when non-zero, else calls `$alloc(bytes)`.
fn build_rt_alloc_reuse() -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
  {
    emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
    f.instruction(&Instruction::LocalGet(0));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(FN_ALLOC));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

fn build_rt_getter(global_idx: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::GlobalGet(global_idx));
  f.instruction(&Instruction::End);
  f
}

fn emit_inc_global(f: &mut Function, global_idx: u32) {
  f.instruction(&Instruction::GlobalGet(global_idx));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::GlobalSet(global_idx));
}

fn emit_header_word1_const_desc(f: &mut Function, aligned_bytes_local: u32, desc_id: i32) {
  f.instruction(&Instruction::LocalGet(aligned_bytes_local));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::LocalGet(aligned_bytes_local));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(desc_id & 0xFFFF));
  f.instruction(&Instruction::I32Or);
}

fn emit_header_word1_local_desc(f: &mut Function, aligned_bytes_local: u32, desc_id_local: u32) {
  f.instruction(&Instruction::LocalGet(aligned_bytes_local));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::LocalGet(aligned_bytes_local));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalGet(desc_id_local));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Or);
}

/// `$str_from_rodata(src_addr: i32, byte_len: i32) -> i32`:
/// Allocates an RC UTF-8 `String` `[rc=1, kind_and_size, byte_len, ...utf8_bytes]`
/// and copies `byte_len` bytes from static linear-memory rodata at `src_addr`.
fn build_rt_str_from_rodata() -> Function {
  // Param 0: src_addr (i32)
  // Param 1: byte_len (i32)
  // Local 2: aligned_bytes (i32)
  // Local 3: ptr (i32)
  let mut f = Function::new([(2, ValType::I32)]);

  // aligned_bytes = (12 + byte_len + 7) & -8 = (byte_len + 19) & -8 (>= 16 for byte_len >= 0)
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(19));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalTee(2));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(3));
  emit_header_word1_const_desc(&mut f, 2, DESC_STRING);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}

/// `$str_concat(a: i32, b: i32) -> i32`:
/// Allocates a fresh RC UTF-8 `String` concatenating `a` and `b`, then drops both
/// consumed operands `a` and `b`.
fn build_rt_str_concat() -> Function {
  // Param 0: a (i32)
  // Param 1: b (i32)
  // Local 2: len_a (i32)
  // Local 3: len_b (i32)
  // Local 4: total_len (i32)
  // Local 5: aligned_bytes (i32)
  // Local 6: dst (i32)
  let mut f = Function::new([(5, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));

  f.instruction(&Instruction::I32Const(19));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalTee(5));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  emit_header_word1_const_desc(&mut f, 5, DESC_STRING);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(FN_RC_DROP));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  f
}

/// `$str_eq_borrow(a: i32, b: i32) -> i32`:
/// Non-consuming structural byte equality check on two UTF-8 `String` pointers.
fn build_rt_str_eq_borrow() -> Function {
  // Param 0: a (i32)
  // Param 1: b (i32)
  // Local 2: len (i32)
  // Local 3: i (i32)
  let mut f = Function::new([(2, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));

    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  f
}

/// `$str_char_count(s: i32) -> f64`:
/// Counts Unicode scalar values (`char`s) in UTF-8 `String` `s` (matching Calcit
/// `s.chars().count()`), drops `s`, and returns the count as `f64`.
fn build_rt_str_char_count() -> Function {
  // Param 0: s (i32)
  // Local 1: len (i32)
  // Local 2: i (i32)
  // Local 3: chars (i32)
  let mut f = Function::new([(3, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(1));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    // Every UTF-8 Unicode scalar starts with a leading byte `(b & 0xC0) != 0x80`.
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
    f.instruction(&Instruction::I32Const(0xC0));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Const(0x80));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::F64ConvertI32U);
  f.instruction(&Instruction::End);
  f
}

/// `$list_prepare_append` / `$list_prepare_prepend` `(xs: i32, desc_id: i32) -> i32`:
/// Prepares a `List<T>` buffer with `len + 1` live slots:
/// - When `rc == 1` and `len < cap`, mutates `xs` in place (incrementing `$reuse_hits`).
/// - When `rc == 1` and `len == cap`, grows capacity (`max(4, cap * 2)`), moves
///   existing elements without child RC traffic, and recycles `xs` via `$free`.
/// - When `rc > 1`, allocates a fresh persistent buffer, copies existing elements
///   (calling `$rc_dup` on heap elements), and decrements `xs` via `$rc_drop`.
fn build_rt_list_prepare_push(is_prepend: bool) -> Function {
  // Param 0: xs (i32)
  // Param 1: desc_id (i32)
  // Local 2: len (i32)
  // Local 3: cap (i32)
  // Local 4: new_cap (i32)
  // Local 5: aligned_bytes (i32)
  // Local 6: dst (i32)
  // Local 7: i (i32)
  let mut f = Function::new([(6, ValType::I32)]);
  let copy_dst_offset: i32 = if is_prepend { 24 } else { 16 };

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(3));

  // Check unique ownership: load_i32(xs + 0) == 1
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Fast path: len < cap -> in-place reuse!
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      if is_prepend {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(24));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(16));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        }
        f.instruction(&Instruction::End);
      }

      // Update desc_id in header word 1 while preserving size_tag.
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(4)));
      f.instruction(&Instruction::I32Const(-65536));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0xFFFF));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      // len += 1
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // Unique owner grow (rc == 1 && len == cap): new_cap = select(4, cap << 1, cap < 2)
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalTee(4));

    // aligned_bytes = 16 + (new_cap << 3)
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(5));

    f.instruction(&Instruction::Call(FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    emit_header_word1_local_desc(&mut f, 5, 1);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(copy_dst_offset));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    // Transfer element ownership directly; free only the old backing cell.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_FREE));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1): new_cap = len + 1
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));

  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(5));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  emit_header_word1_local_desc(&mut f, 5, 1);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(copy_dst_offset));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::Call(FN_RC_DUP));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  f
}

// ---------------------------------------------------------------------------
// Function & Expression Codegen
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ReuseSlot {
  reuse_ptr_local: u32,
  src_local: u32,
}

struct FnCodegen<'a> {
  owner: &'a str,
  registry: &'a TypeRegistry,
  user_fns: &'a HashMap<(String, String), UserFnInfo>,
  param_count: u32,
  param_types: Vec<ValType>,
  extra_locals: Vec<ValType>,
  local_scopes: HashMap<PerceusLocal, Vec<u32>>,
  local_eff_types: LocalEffTypeMap,
  reuse_slots: HashMap<ReuseToken, ReuseSlot>,
  instrs: Vec<Instruction<'static>>,
  block_depth: u32,
  recur_loop_depth: Option<u32>,
}

impl<'a> FnCodegen<'a> {
  fn new(
    owner: &'a str,
    perceus_fn: &PerceusFn,
    registry: &'a TypeRegistry,
    user_fns: &'a HashMap<(String, String), UserFnInfo>,
  ) -> Self {
    let mut local_scopes: HashMap<PerceusLocal, Vec<u32>> = HashMap::new();
    let mut local_eff_types: LocalEffTypeMap = HashMap::new();
    let mut param_types = Vec::with_capacity(perceus_fn.params.len());
    for (i, param) in perceus_fn.params.iter().enumerate() {
      param_types.push(wasm_val_type(param.ty.as_ref()));
      let key = param.local();
      local_scopes.entry(key.clone()).or_default().push(i as u32);
      local_eff_types.entry(key).or_default().push(param.ty.clone());
    }
    Self {
      owner,
      registry,
      user_fns,
      param_count: perceus_fn.params.len() as u32,
      param_types,
      extra_locals: Vec::new(),
      local_scopes,
      local_eff_types,
      reuse_slots: HashMap::new(),
      instrs: Vec::new(),
      block_depth: 0,
      recur_loop_depth: None,
    }
  }

  fn alloc_local(&mut self, ty: ValType) -> u32 {
    let idx = self.param_count + self.extra_locals.len() as u32;
    self.extra_locals.push(ty);
    idx
  }

  fn bind_local_typed(&mut self, local: PerceusLocal, ty: ValType, eff_ty: Arc<CalcitTypeAnnotation>) -> u32 {
    let idx = self.alloc_local(ty);
    self.local_scopes.entry(local.clone()).or_default().push(idx);
    self.local_eff_types.entry(local).or_default().push(eff_ty);
    idx
  }

  fn unbind_local(&mut self, local: &PerceusLocal) {
    if let Some(stack) = self.local_scopes.get_mut(local) {
      stack.pop();
    }
    if let Some(stack) = self.local_eff_types.get_mut(local) {
      stack.pop();
    }
  }

  fn effective_type(&mut self, expr: &PerceusExpr) -> Arc<CalcitTypeAnnotation> {
    resolve_effective_expr_type(expr, &mut self.local_eff_types)
  }

  fn local_wasm_type(&self, wasm_idx: u32) -> ValType {
    if wasm_idx < self.param_count {
      self.param_types[wasm_idx as usize]
    } else {
      self.extra_locals[(wasm_idx - self.param_count) as usize]
    }
  }

  fn lookup_local(&self, local: &PerceusLocal) -> Result<u32, PerceusCodegenError> {
    self
      .local_scopes
      .get(local)
      .and_then(|stack| stack.last().copied())
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unbound local `{}` (idx {})", local.sym, local.idx)))
  }

  fn emit(&mut self, instr: Instruction<'static>) {
    self.instrs.push(instr);
  }

  fn emit_sequence(&mut self, exprs: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if exprs.is_empty() {
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    let last = exprs.len() - 1;
    for expr in &exprs[..last] {
      self.emit_expr(expr)?;
      self.emit(Instruction::Drop);
    }
    self.emit_expr(&exprs[last])
  }

  fn resolve_struct_layout(
    &self,
    struct_def: Option<&Arc<CalcitStructDef>>,
    ty: &CalcitTypeAnnotation,
    overrides: Option<StructFieldOverrides<'_>>,
  ) -> Result<&'a StructLayout, PerceusCodegenError> {
    self
      .registry
      .lookup_struct_spec(struct_def, ty, overrides)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("cannot resolve nominal struct layout for type {ty:?}")))
  }

  fn resolve_enum_layout(
    &self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
    variant_override: Option<EnumVariantOverride<'_>>,
  ) -> Result<&'a EnumLayout, PerceusCodegenError> {
    self
      .registry
      .lookup_enum_spec(enum_def, ty, variant_override)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("cannot resolve nominal enum layout for type {ty:?}")))
  }

  fn emit_load_slot(&mut self, offset: u64, ty: ValType) {
    match ty {
      ValType::F64 => self.emit(Instruction::F64Load(mem_f64(offset))),
      ValType::I32 => self.emit(Instruction::I32Load(mem_i32(offset))),
      _ => unreachable!("only F64 and I32 value types are emitted"),
    }
  }

  fn emit_store_slot(&mut self, offset: u64, ty: ValType) {
    match ty {
      ValType::F64 => self.emit(Instruction::F64Store(mem_f64(offset))),
      ValType::I32 => self.emit(Instruction::I32Store(mem_i32(offset))),
      _ => unreachable!("only F64 and I32 value types are emitted"),
    }
  }

  fn emit_expr(&mut self, expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    match &expr.kind {
      PerceusExprKind::Literal(lit) => match lit {
        TypedLiteral::Number(n) => {
          self.emit(Instruction::F64Const(Ieee64::from(*n)));
          Ok(())
        }
        TypedLiteral::Bool(b) => {
          self.emit(Instruction::I32Const(i32::from(*b)));
          Ok(())
        }
        TypedLiteral::Unit | TypedLiteral::Nil => {
          self.emit(Instruction::I32Const(0));
          Ok(())
        }
        TypedLiteral::Tag(tag) => {
          let id = self.registry.tag_ids.get(tag.ref_str()).copied().unwrap_or(0);
          self.emit(Instruction::I32Const(id));
          Ok(())
        }
        TypedLiteral::Str(s) => {
          let (src_addr, byte_len) = self.registry.lookup_string(s.as_bytes());
          self.emit(Instruction::I32Const(src_addr));
          self.emit(Instruction::I32Const(byte_len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          Ok(())
        }
        TypedLiteral::Buffer(_) => Err(PerceusCodegenError::new(
          self.owner,
          format!("literal `{lit:?}` is not yet supported in the Perceus RC prototype backend"),
        )),
      },

      PerceusExprKind::Local { sym, idx } => {
        let local = PerceusLocal::new(sym.clone(), *idx);
        let wasm_idx = self.lookup_local(&local)?;
        self.emit(Instruction::LocalGet(wasm_idx));
        Ok(())
      }

      PerceusExprKind::Dup { local, body, .. } => {
        let wasm_idx = self.lookup_local(local)?;
        if self.local_wasm_type(wasm_idx) == ValType::I32 {
          self.emit(Instruction::LocalGet(wasm_idx));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit_expr(body)
      }

      PerceusExprKind::Drop { local, body, .. } => {
        let wasm_idx = self.lookup_local(local)?;
        if self.local_wasm_type(wasm_idx) == ValType::I32 {
          self.emit(Instruction::LocalGet(wasm_idx));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        self.emit_expr(body)
      }

      PerceusExprKind::DropReuse { local, token, body, .. } => {
        let src_local = self.lookup_local(local)?;
        let reuse_ptr_local = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(src_local));
        self.emit(Instruction::Call(FN_RC_DROP_REUSE));
        self.emit(Instruction::LocalSet(reuse_ptr_local));

        let prev = self.reuse_slots.insert(
          *token,
          ReuseSlot {
            reuse_ptr_local,
            src_local,
          },
        );
        let res = self.emit_expr(body);
        if let Some(old) = prev {
          self.reuse_slots.insert(*token, old);
        } else {
          self.reuse_slots.remove(token);
        }
        res
      }

      PerceusExprKind::ReuseAlloc { token, layout, kind } => self.emit_reuse_alloc(*token, layout, kind),

      PerceusExprKind::Let { binding, init, body } => {
        let init_eff = self.effective_type(init);
        let bind_eff = merge_type_evidence(&binding.ty, &init_eff);
        self.emit_expr(init)?;
        let val_ty = wasm_val_type(bind_eff.as_ref());
        let local = binding.local();
        let wasm_idx = self.bind_local_typed(local.clone(), val_ty, bind_eff);
        self.emit(Instruction::LocalSet(wasm_idx));
        let res = self.emit_sequence(body);
        self.unbind_local(&local);
        res
      }

      PerceusExprKind::Do(items) => self.emit_sequence(items),

      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        let eff_ty = self.effective_type(expr);
        self.emit_expr(cond)?;
        let res_ty = wasm_val_type(eff_ty.as_ref());
        self.emit(Instruction::If(BlockType::Result(res_ty)));
        self.block_depth += 1;
        self.emit_expr(then_branch)?;
        self.emit(Instruction::Else);
        self.emit_expr(else_branch)?;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        Ok(())
      }

      PerceusExprKind::Recur(args) => {
        let loop_depth = self
          .recur_loop_depth
          .ok_or_else(|| PerceusCodegenError::new(self.owner, "Recur encountered outside a loop-wrapped function"))?;
        if args.len() != self.param_count as usize {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("Recur arity mismatch: expected {}, got {}", self.param_count, args.len()),
          ));
        }
        // Evaluate all next-iteration arguments into temporaries first so later
        // argument expressions can still read current parameter values.
        let mut temps = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
          self.emit_expr(arg)?;
          let tmp = self.alloc_local(self.param_types[i]);
          self.emit(Instruction::LocalSet(tmp));
          temps.push(tmp);
        }
        for (i, tmp) in temps.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(tmp));
          self.emit(Instruction::LocalSet(i as u32));
        }
        let relative_depth = self.block_depth - loop_depth;
        self.emit(Instruction::Br(relative_depth));
        Ok(())
      }

      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if let Some(info) = self.user_fns.get(&(callee_ns.to_string(), callee_def.to_string())) {
          if args.len() != info.param_types.len() {
            return Err(PerceusCodegenError::new(
              self.owner,
              format!(
                "direct call `{callee_ns}/{callee_def}` arity mismatch: expected {}, got {}",
                info.param_types.len(),
                args.len()
              ),
            ));
          }
          for arg in args {
            self.emit_expr(arg)?;
          }
          self.emit(Instruction::Call(info.func_idx));
          Ok(())
        } else if callee_ns.as_ref() == "calcit.core" {
          let eff_ty = self.effective_type(expr);
          self.emit_core_call(eff_ty.as_ref(), callee_def.as_ref(), args)
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("direct call target `{callee_ns}/{callee_def}` not found in PerceusProgram"),
          ))
        }
      }

      PerceusExprKind::CallProc { proc, args } => {
        let eff_ty = self.effective_type(expr);
        self.emit_call_proc(eff_ty.as_ref(), *proc, args)
      }

      PerceusExprKind::CallMethod { receiver, method, args } => {
        let eff_ty = self.effective_type(expr);
        self.emit_call_method(eff_ty.as_ref(), receiver, method.as_ref(), args)
      }

      PerceusExprKind::ListLiteral { elem_ty, elements } => {
        let eff_ty = self.effective_type(expr);
        self.emit_list_literal(eff_ty.as_ref(), Some(elem_ty.as_ref()), elements)
      }

      PerceusExprKind::StructConstruct { struct_def, fields } => {
        let eff_ty = self.effective_type(expr);
        let overrides: Vec<(EdnTag, ValType, RcOwnershipClass)> = fields
          .iter()
          .map(|(t, v)| {
            let v_eff = self.effective_type(v);
            (
              t.clone(),
              wasm_val_type(v_eff.as_ref()),
              effective_ownership(v.ownership, v_eff.as_ref()),
            )
          })
          .collect();
        let layout = self.resolve_struct_layout(struct_def.as_ref(), eff_ty.as_ref(), Some(&overrides))?;
        // Evaluate field values left-to-right before allocation.
        let mut evaluated: Vec<(usize, u32, ValType)> = Vec::with_capacity(fields.len());
        for (tag, val_expr) in fields {
          let field_idx = layout
            .resolve_field_index(tag, None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown struct field `:{tag}` in StructConstruct")))?;
          let f_ty = layout.fields[field_idx].val_type;
          self.emit_expr(val_expr)?;
          let tmp = self.alloc_local(f_ty);
          self.emit(Instruction::LocalSet(tmp));
          evaluated.push((field_idx, tmp, f_ty));
        }

        let ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(ptr));
        self.emit(Instruction::I32Const(layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        for (field_idx, tmp, f_ty) in evaluated {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(StructLayout::field_offset(field_idx), f_ty);
        }
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }

      PerceusExprKind::StructFieldGet {
        target,
        field,
        field_index,
      } => {
        let target_eff = self.effective_type(target);
        let layout = self.resolve_struct_layout(None, target_eff.as_ref(), None)?;
        let idx = layout
          .resolve_field_index(field, *field_index)
          .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown struct field `:{field}` in StructFieldGet")))?;
        let f_layout = &layout.fields[idx];
        let offset = StructLayout::field_offset(idx);

        // Borrow optimization: reading a field from a HeapManaged local borrows it
        // without dropping the target; non-local targets are consumed and dropped.
        let borrowed_local = matches!(&target.kind, PerceusExprKind::Local { .. }) && target.ownership.is_heap_managed();
        if borrowed_local {
          self.emit_expr(target)?;
          self.emit_load_slot(offset, f_layout.val_type);
          if f_layout.ownership.is_heap_managed() {
            let val_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalTee(val_tmp));
            self.emit(Instruction::Call(FN_RC_DUP));
            self.emit(Instruction::LocalGet(val_tmp));
          }
        } else {
          self.emit_expr(target)?;
          let target_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(target_tmp));
          self.emit_load_slot(offset, f_layout.val_type);
          let val_tmp = self.alloc_local(f_layout.val_type);
          self.emit(Instruction::LocalSet(val_tmp));
          if f_layout.ownership.is_heap_managed() {
            self.emit(Instruction::LocalGet(val_tmp));
            self.emit(Instruction::Call(FN_RC_DUP));
          }
          if target.ownership.is_heap_managed() {
            self.emit(Instruction::LocalGet(target_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
          self.emit(Instruction::LocalGet(val_tmp));
        }
        Ok(())
      }

      PerceusExprKind::StructFieldUpdate { target, updates } => {
        let target_eff = self.effective_type(target);
        let expr_eff = self.effective_type(expr);
        let layout = self
          .resolve_struct_layout(None, target_eff.as_ref(), None)
          .or_else(|_| self.resolve_struct_layout(None, expr_eff.as_ref(), None))?;

        // Evaluate target (consumed) and all update values left-to-right.
        self.emit_expr(target)?;
        let src_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(src_ptr));

        let mut upd_map: HashMap<usize, u32> = HashMap::with_capacity(updates.len());
        for upd in updates {
          let field_idx = layout.resolve_field_index(&upd.field, upd.field_index).ok_or_else(|| {
            PerceusCodegenError::new(self.owner, format!("unknown struct field `:{}` in StructFieldUpdate", upd.field))
          })?;
          let f_ty = layout.fields[field_idx].val_type;
          self.emit_expr(&upd.value)?;
          let tmp = self.alloc_local(f_ty);
          self.emit(Instruction::LocalSet(tmp));
          // If the same field is updated twice, drop the earlier superseded heap value.
          if let Some(old_tmp) = upd_map.insert(field_idx, tmp)
            && layout.fields[field_idx].ownership.is_heap_managed()
          {
            self.emit(Instruction::LocalGet(old_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
        }

        // Allocate fresh struct copy.
        let dst_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(dst_ptr));
        self.emit(Instruction::I32Const(layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        for (i, field) in layout.fields.iter().enumerate() {
          let offset = StructLayout::field_offset(i);
          if let Some(&val_tmp) = upd_map.get(&i) {
            self.emit(Instruction::LocalGet(dst_ptr));
            self.emit(Instruction::LocalGet(val_tmp));
            self.emit_store_slot(offset, field.val_type);
          } else {
            self.emit(Instruction::LocalGet(dst_ptr));
            self.emit(Instruction::LocalGet(src_ptr));
            self.emit_load_slot(offset, field.val_type);
            if field.ownership.is_heap_managed() {
              let copy_tmp = self.alloc_local(ValType::I32);
              self.emit(Instruction::LocalTee(copy_tmp));
              self.emit(Instruction::Call(FN_RC_DUP));
              self.emit(Instruction::LocalGet(copy_tmp));
            }
            self.emit_store_slot(offset, field.val_type);
          }
        }

        // `StructFieldUpdate` consumes `target`.
        self.emit(Instruction::LocalGet(src_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));

        self.emit(Instruction::LocalGet(dst_ptr));
        Ok(())
      }

      PerceusExprKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        let eff_ty = self.effective_type(expr);
        let actual: Vec<(ValType, RcOwnershipClass)> = payloads
          .iter()
          .map(|p| {
            let p_eff = self.effective_type(p);
            (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
          })
          .collect();
        let layout = self.resolve_enum_layout(enum_def.as_ref(), eff_ty.as_ref(), Some((variant, *variant_index, &actual)))?;
        let v_idx = layout
          .resolve_variant_index(variant, *variant_index)
          .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown enum variant `:{variant}` in EnumConstruct")))?;
        let v_layout = &layout.variants[v_idx];
        if payloads.len() != v_layout.payloads.len() {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!(
              "enum variant `:{variant}` arity mismatch: expected {}, got {}",
              v_layout.payloads.len(),
              payloads.len()
            ),
          ));
        }

        let mut payload_tmps = Vec::with_capacity(payloads.len());
        for (p_expr, &(p_ty, _)) in payloads.iter().zip(v_layout.payloads.iter()) {
          self.emit_expr(p_expr)?;
          let tmp = self.alloc_local(p_ty);
          self.emit(Instruction::LocalSet(tmp));
          payload_tmps.push((tmp, p_ty));
        }

        let ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(ptr));
        self.emit(Instruction::I32Const(layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Const(v_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));

        for (j, (tmp, p_ty)) in payload_tmps.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(EnumLayout::payload_offset(j), p_ty);
        }

        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }

      PerceusExprKind::Match { scrutinee, enum_def, arms } => {
        let scrut_eff = self.effective_type(scrutinee);
        let expr_eff = self.effective_type(expr);
        let layout = self.resolve_enum_layout(enum_def.as_ref(), scrut_eff.as_ref(), None)?;
        self.emit_expr(scrutinee)?;
        let scrut_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(scrut_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        let tag_local = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tag_local));

        let res_ty = wasm_val_type(expr_eff.as_ref());
        let mut open_ifs = 0usize;
        let mut saw_wildcard = false;

        for arm in arms {
          match &arm.pattern {
            PerceusMatchPattern::Variant {
              tag,
              variant_index,
              bindings,
            } => {
              let v_idx = layout
                .resolve_variant_index(tag, *variant_index)
                .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown enum variant `:{tag}` in Match")))?;
              let v_layout = &layout.variants[v_idx];
              if bindings.len() != v_layout.payloads.len() {
                return Err(PerceusCodegenError::new(
                  self.owner,
                  format!(
                    "match arm `:{tag}` binding count mismatch: expected {}, got {}",
                    v_layout.payloads.len(),
                    bindings.len()
                  ),
                ));
              }

              self.emit(Instruction::LocalGet(tag_local));
              self.emit(Instruction::I32Const(v_idx as i32));
              self.emit(Instruction::I32Eq);
              self.emit(Instruction::If(BlockType::Result(res_ty)));
              self.block_depth += 1;
              open_ifs += 1;

              // Extract variant payloads; heap-managed bindings receive an independent RC +1.
              let mut bound_locals = Vec::with_capacity(bindings.len());
              for (j, binding) in bindings.iter().enumerate() {
                let b_eff = resolve_enum_variant_payload_type(enum_def.as_ref(), scrut_eff.as_ref(), tag, *variant_index, j)
                  .map(|inst| merge_type_evidence(&binding.ty, &inst))
                  .unwrap_or_else(|| binding.ty.clone());
                let p_ty = if !matches!(
                  b_eff.as_ref(),
                  CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never | CalcitTypeAnnotation::TypeVar(_)
                ) {
                  wasm_val_type(b_eff.as_ref())
                } else {
                  v_layout.payloads[j].0
                };
                let local_key = binding.local();
                let b_wasm = self.bind_local_typed(local_key.clone(), p_ty, b_eff);
                self.emit(Instruction::LocalGet(scrut_ptr));
                self.emit_load_slot(EnumLayout::payload_offset(j), p_ty);
                self.emit(Instruction::LocalSet(b_wasm));
                if binding.ownership.is_heap_managed() || v_layout.payloads[j].1.is_heap_managed() {
                  self.emit(Instruction::LocalGet(b_wasm));
                  self.emit(Instruction::Call(FN_RC_DUP));
                }
                bound_locals.push(local_key);
              }

              let arm_res = self.emit_expr(&arm.body);
              for local_key in &bound_locals {
                self.unbind_local(local_key);
              }
              arm_res?;

              self.emit(Instruction::Else);
            }
            PerceusMatchPattern::Wildcard => {
              self.emit_expr(&arm.body)?;
              saw_wildcard = true;
              break;
            }
          }
        }

        if !saw_wildcard {
          self.emit(Instruction::Unreachable);
        }
        for _ in 0..open_ifs {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        Ok(())
      }

      other => Err(PerceusCodegenError::new(
        self.owner,
        format!(
          "unsupported PerceusExprKind `{}` in Perceus RC WASM prototype backend",
          expr_kind_name(other)
        ),
      )),
    }
  }

  fn emit_reuse_alloc(&mut self, token: ReuseToken, layout: &ReuseLayout, kind: &ReuseAllocKind) -> Result<(), PerceusCodegenError> {
    let slot = self
      .reuse_slots
      .get(&token)
      .copied()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("ReuseAlloc references unknown ReuseToken({})", token.0)))?;

    match kind {
      ReuseAllocKind::StructUpdate { updates } => {
        let (struct_def, ty) = match layout {
          ReuseLayout::Struct { struct_def, ty } => (struct_def.as_ref(), ty.as_ref()),
          ReuseLayout::Enum { .. } => {
            return Err(PerceusCodegenError::new(
              self.owner,
              "ReuseAlloc(StructUpdate) cannot target an Enum layout",
            ));
          }
        };
        let s_layout = self.resolve_struct_layout(struct_def, ty, None)?;

        // Evaluate all update expressions left-to-right.
        let mut upd_map: HashMap<usize, u32> = HashMap::with_capacity(updates.len());
        for upd in updates {
          let field_idx = s_layout.resolve_field_index(&upd.field, upd.field_index).ok_or_else(|| {
            PerceusCodegenError::new(
              self.owner,
              format!("unknown struct field `:{}` in ReuseAlloc(StructUpdate)", upd.field),
            )
          })?;
          let f_ty = s_layout.fields[field_idx].val_type;
          self.emit_expr(&upd.value)?;
          let tmp = self.alloc_local(f_ty);
          self.emit(Instruction::LocalSet(tmp));
          if let Some(old_tmp) = upd_map.insert(field_idx, tmp)
            && s_layout.fields[field_idx].ownership.is_heap_managed()
          {
            self.emit(Instruction::LocalGet(old_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
        }

        let dst_ptr = self.alloc_local(ValType::I32);

        // Fast path: reuse_ptr != 0 -> mutate in-place without allocating!
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
          self.emit(Instruction::I32Const(s_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC_REUSE));
          self.emit(Instruction::LocalSet(dst_ptr));

          // Drop overwritten heap fields before writing new values.
          let mut sorted_updates: Vec<(usize, u32)> = upd_map.iter().map(|(&i, &v)| (i, v)).collect();
          sorted_updates.sort_by_key(|(i, _)| *i);
          for (i, val_tmp) in sorted_updates {
            let field = &s_layout.fields[i];
            let offset = StructLayout::field_offset(i);
            if field.ownership.is_heap_managed() {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::I32Load(mem_i32(offset)));
              self.emit(Instruction::Call(FN_RC_DROP));
            }
            self.emit(Instruction::LocalGet(dst_ptr));
            self.emit(Instruction::LocalGet(val_tmp));
            self.emit_store_slot(offset, field.val_type);
          }
          self.emit(Instruction::LocalGet(dst_ptr));
        }
        self.emit(Instruction::Else);
        {
          // Shared fallback (rc was > 1, already decremented by DropReuse):
          // allocate fresh struct and copy unchanged fields from `slot.src_local`.
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Const(s_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC_REUSE));
          self.emit(Instruction::LocalTee(dst_ptr));
          self.emit(Instruction::I32Const(s_layout.kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));

          for (i, field) in s_layout.fields.iter().enumerate() {
            let offset = StructLayout::field_offset(i);
            if let Some(&val_tmp) = upd_map.get(&i) {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::LocalGet(val_tmp));
              self.emit_store_slot(offset, field.val_type);
            } else {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::LocalGet(slot.src_local));
              self.emit_load_slot(offset, field.val_type);
              if field.ownership.is_heap_managed() {
                let copy_tmp = self.alloc_local(ValType::I32);
                self.emit(Instruction::LocalTee(copy_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
                self.emit(Instruction::LocalGet(copy_tmp));
              }
              self.emit_store_slot(offset, field.val_type);
            }
          }
          self.emit(Instruction::LocalGet(dst_ptr));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        Ok(())
      }

      ReuseAllocKind::StructConstruct { struct_def, fields } => {
        let ty = match layout {
          ReuseLayout::Struct { ty, .. } | ReuseLayout::Enum { ty, .. } => ty.as_ref(),
        };
        let overrides: Vec<(EdnTag, ValType, RcOwnershipClass)> = fields
          .iter()
          .map(|(t, v)| {
            let v_eff = self.effective_type(v);
            (
              t.clone(),
              wasm_val_type(v_eff.as_ref()),
              effective_ownership(v.ownership, v_eff.as_ref()),
            )
          })
          .collect();
        let s_layout = self.resolve_struct_layout(struct_def.as_ref(), ty, Some(&overrides))?;

        let mut evaluated = Vec::with_capacity(fields.len());
        for (tag, val_expr) in fields {
          let field_idx = s_layout.resolve_field_index(tag, None).ok_or_else(|| {
            PerceusCodegenError::new(self.owner, format!("unknown struct field `:{tag}` in ReuseAlloc(StructConstruct)"))
          })?;
          let f_ty = s_layout.fields[field_idx].val_type;
          self.emit_expr(val_expr)?;
          let tmp = self.alloc_local(f_ty);
          self.emit(Instruction::LocalSet(tmp));
          evaluated.push((field_idx, tmp, f_ty));
        }

        // Drop old object's heap children before overwriting the reused cell.
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::Call(FN_RC_DROP_CHILDREN));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        let dst_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::I32Const(s_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC_REUSE));
        self.emit(Instruction::LocalTee(dst_ptr));
        self.emit(Instruction::I32Const(s_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        for (field_idx, tmp, f_ty) in evaluated {
          self.emit(Instruction::LocalGet(dst_ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(StructLayout::field_offset(field_idx), f_ty);
        }
        self.emit(Instruction::LocalGet(dst_ptr));
        Ok(())
      }

      ReuseAllocKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } => {
        let ty = match layout {
          ReuseLayout::Enum { ty, .. } | ReuseLayout::Struct { ty, .. } => ty.as_ref(),
        };
        let actual: Vec<(ValType, RcOwnershipClass)> = payloads
          .iter()
          .map(|p| {
            let p_eff = self.effective_type(p);
            (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
          })
          .collect();
        let e_layout = self.resolve_enum_layout(enum_def.as_ref(), ty, Some((variant, *variant_index, &actual)))?;
        let v_idx = e_layout.resolve_variant_index(variant, *variant_index).ok_or_else(|| {
          PerceusCodegenError::new(
            self.owner,
            format!("unknown enum variant `:{variant}` in ReuseAlloc(EnumConstruct)"),
          )
        })?;
        let v_layout = &e_layout.variants[v_idx];
        if payloads.len() != v_layout.payloads.len() {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!(
              "ReuseAlloc enum variant `:{variant}` arity mismatch: expected {}, got {}",
              v_layout.payloads.len(),
              payloads.len()
            ),
          ));
        }

        let mut payload_tmps = Vec::with_capacity(payloads.len());
        for (p_expr, &(p_ty, _)) in payloads.iter().zip(v_layout.payloads.iter()) {
          self.emit_expr(p_expr)?;
          let tmp = self.alloc_local(p_ty);
          self.emit(Instruction::LocalSet(tmp));
          payload_tmps.push((tmp, p_ty));
        }

        // Drop old variant's heap children before overwriting the reused cell.
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::Call(FN_RC_DROP_CHILDREN));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        let dst_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(slot.reuse_ptr_local));
        self.emit(Instruction::I32Const(e_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC_REUSE));
        self.emit(Instruction::LocalTee(dst_ptr));
        self.emit(Instruction::I32Const(e_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));

        self.emit(Instruction::LocalGet(dst_ptr));
        self.emit(Instruction::I32Const(v_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));

        for (j, (tmp, p_ty)) in payload_tmps.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(dst_ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(EnumLayout::payload_offset(j), p_ty);
        }

        self.emit(Instruction::LocalGet(dst_ptr));
        Ok(())
      }
    }
  }

  fn emit_list_literal(
    &mut self,
    list_ty: &CalcitTypeAnnotation,
    fallback_elem_ty: Option<&CalcitTypeAnnotation>,
    elements: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let mut evaluated: Vec<(u32, ValType)> = Vec::with_capacity(elements.len());
    let mut any_elem_heap = false;
    for elem in elements {
      let elem_eff = self.effective_type(elem);
      if effective_ownership(elem.ownership, elem_eff.as_ref()).is_heap_managed() {
        any_elem_heap = true;
      }
      let v_ty = wasm_val_type(elem_eff.as_ref());
      self.emit_expr(elem)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, v_ty));
    }

    let is_heap = if !elements.is_empty() {
      any_elem_heap
    } else {
      extract_list_elem_type(list_ty)
        .map(|et| classify_ownership(et.as_ref()).is_heap_managed())
        .or_else(|| fallback_elem_ty.map(classify_ownership).map(RcOwnershipClass::is_heap_managed))
        .unwrap_or(false)
    };
    let desc_id = if is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
    let len = elements.len() as i32;
    let total_bytes = (16 + len * 8).max(MIN_ALLOC_BYTES);
    let size_tag = total_bytes.min(FREE_LIST_MAX_BYTES);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(len));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(len));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (i, (tmp, v_ty)) in evaluated.into_iter().enumerate() {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tmp));
      self.emit_store_slot(16 + (i as u64) * 8, v_ty);
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  fn emit_list_count(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(len_tmp));

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  fn emit_list_empty(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Eqz);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  fn emit_list_push(&mut self, xs_expr: &PerceusExpr, elem_expr: &PerceusExpr, is_prepend: bool) -> Result<(), PerceusCodegenError> {
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let elem_eff = self.effective_type(elem_expr);
    let elem_val_ty = wasm_val_type(elem_eff.as_ref());
    self.emit_expr(elem_expr)?;
    let elem_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(elem_tmp));

    let desc_id = if effective_ownership(elem_expr.ownership, elem_eff.as_ref()).is_heap_managed() {
      DESC_LIST_HEAP
    } else {
      DESC_LIST_SCALAR
    };

    if is_prepend {
      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_LIST_PREPARE_PREPEND));
      self.emit(Instruction::LocalTee(dst_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit_store_slot(16, elem_val_ty);
      self.emit(Instruction::LocalGet(dst_tmp));
    } else {
      let old_len_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_len_tmp));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
      self.emit(Instruction::LocalTee(dst_tmp));
      self.emit(Instruction::LocalGet(old_len_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit_store_slot(16, elem_val_ty);
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    Ok(())
  }

  fn emit_list_nth_unchecked(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(expr_ty.clone()));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(idx_expr)?;
    let idx_tmp = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    // Validate `idx >= 0.0 && idx == trunc(idx) && idx < f64(len)`.
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(i_tmp));

    let val_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::LocalGet(i_tmp));
    self.emit(Instruction::I32Const(3));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Add);
    self.emit_load_slot(16, elem_val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    if elem_is_heap {
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
    }
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(val_tmp));
    Ok(())
  }

  fn emit_list_nth_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fallback_opt;
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
      fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem_ty]));
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;
    let (elem_val_ty, elem_own) = opt_layout.variants[some_idx]
      .payloads
      .first()
      .copied()
      .unwrap_or((ValType::I32, RcOwnershipClass::HeapManaged));

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(idx_expr)?;
    let idx_tmp = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32TruncF64U);
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(val_tmp));

      if elem_own.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(EnumLayout::payload_offset(0), elem_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_list_edge_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    is_last: bool,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fallback_opt;
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
      fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem_ty]));
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;
    let (elem_val_ty, elem_own) = opt_layout.variants[some_idx]
      .payloads
      .first()
      .copied()
      .unwrap_or((ValType::I32, RcOwnershipClass::HeapManaged));

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GtU);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(elem_val_ty);
      if is_last {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
      } else {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit_load_slot(16, elem_val_ty);
      }
      self.emit(Instruction::LocalSet(val_tmp));

      if elem_own.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(EnumLayout::payload_offset(0), elem_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_list_rest(&mut self, expr_ty: &CalcitTypeAnnotation, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_is_heap = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_list_elem_type(expr_ty))
      .is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed());
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32GtU);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let new_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(new_len));

      let total_bytes = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(new_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(total_bytes));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst_tmp));

      // (min(total_bytes, FREE_LIST_MAX_BYTES) << 16) | desc_id
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(desc_id & 0xFFFF));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(new_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(new_len));
      self.emit(Instruction::I32Store(mem_i32(12)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(24));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(new_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

      if elem_is_heap {
        // When xs is uniquely owned, drop element 0 and free xs directly;
        // when shared, dup remaining elements and decrement xs.
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::I32Load(mem_i32(0)));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::Call(FN_FREE));
        }
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(len_tmp));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            self.emit(Instruction::LocalGet(xs_tmp));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load(mem_i32(16)));
            self.emit(Instruction::Call(FN_RC_DUP));

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      } else {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }

      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit_list_literal(expr_ty, None, &[])?;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_borrowed_equals(
    &mut self,
    ty: &CalcitTypeAnnotation,
    a_local: u32,
    b_local: u32,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    if depth > 16 {
      return Err(PerceusCodegenError::new(
        self.owner,
        "exceeded maximum structural equality nesting depth",
      ));
    }
    if let CalcitTypeAnnotation::TypeSlot(slot) = ty
      && let Some(resolved) = resolve_type_slot(slot.as_ref())
    {
      return self.emit_borrowed_equals(resolved.as_ref(), a_local, b_local, depth + 1);
    }

    if classify_ownership(ty).is_scalar() {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      match wasm_val_type(ty) {
        ValType::F64 => self.emit(Instruction::F64Eq),
        ValType::I32 => self.emit(Instruction::I32Eq),
        _ => unreachable!(),
      }
      return Ok(());
    }

    if matches!(ty, CalcitTypeAnnotation::String) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_STR_EQ_BORROW));
      return Ok(());
    }

    if let Some(elem_ty) = extract_list_elem_type(ty) {
      let elem_val_ty = wasm_val_type(elem_ty.as_ref());
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let len_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(len_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
          let eq_acc = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(eq_acc));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(len_a));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            let ea = self.alloc_local(elem_val_ty);
            self.emit(Instruction::LocalGet(a_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(ea));

            let eb = self.alloc_local(elem_val_ty);
            self.emit(Instruction::LocalGet(b_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(eb));

            self.emit_borrowed_equals(elem_ty.as_ref(), ea, eb, depth + 1)?;
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(eq_acc));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Some(tmpl) = self.registry.resolve_struct_template(None, ty) {
      let applied = extract_applied_type_args(ty);
      let mut bindings = HashMap::new();
      for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
        bindings.insert(g.clone(), arg.clone());
      }
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      if tmpl.fields.is_empty() {
        self.emit(Instruction::I32Const(1));
      } else {
        let mut open_ifs = 0usize;
        for (i, f_tmpl) in tmpl.fields.iter().enumerate() {
          let f_ty = if bindings.is_empty() {
            f_tmpl.ty.clone()
          } else {
            f_tmpl.ty.substitute_type_vars(&bindings)
          };
          let v_ty = wasm_val_type(f_ty.as_ref());
          let offset = StructLayout::field_offset(i);
          let fa = self.alloc_local(v_ty);
          self.emit(Instruction::LocalGet(a_local));
          self.emit_load_slot(offset, v_ty);
          self.emit(Instruction::LocalSet(fa));

          let fb = self.alloc_local(v_ty);
          self.emit(Instruction::LocalGet(b_local));
          self.emit_load_slot(offset, v_ty);
          self.emit(Instruction::LocalSet(fb));

          self.emit_borrowed_equals(f_ty.as_ref(), fa, fb, depth + 1)?;
          if i + 1 < tmpl.fields.len() {
            self.emit(Instruction::If(BlockType::Result(ValType::I32)));
            self.block_depth += 1;
            open_ifs += 1;
          }
        }
        for _ in 0..open_ifs {
          self.emit(Instruction::Else);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Some(tmpl) = self.registry.resolve_enum_template(None, ty) {
      let applied = extract_applied_type_args(ty);
      let mut bindings = HashMap::new();
      for (g, arg) in tmpl.generics.iter().zip(applied.iter()) {
        bindings.insert(g.clone(), arg.clone());
      }
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let tag_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(tag_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let mut open_var_ifs = 0usize;
          for (v_idx, v_tmpl) in tmpl.variants.iter().enumerate() {
            if v_tmpl.payload_types.is_empty() {
              continue;
            }
            self.emit(Instruction::LocalGet(tag_a));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(ValType::I32)));
            self.block_depth += 1;
            open_var_ifs += 1;
            {
              let mut open_p_ifs = 0usize;
              for (p_idx, pt) in v_tmpl.payload_types.iter().enumerate() {
                let sub = if bindings.is_empty() {
                  pt.clone()
                } else {
                  pt.substitute_type_vars(&bindings)
                };
                let v_ty = wasm_val_type(sub.as_ref());
                let offset = EnumLayout::payload_offset(p_idx);
                let pa = self.alloc_local(v_ty);
                self.emit(Instruction::LocalGet(a_local));
                self.emit_load_slot(offset, v_ty);
                self.emit(Instruction::LocalSet(pa));

                let pb = self.alloc_local(v_ty);
                self.emit(Instruction::LocalGet(b_local));
                self.emit_load_slot(offset, v_ty);
                self.emit(Instruction::LocalSet(pb));

                self.emit_borrowed_equals(sub.as_ref(), pa, pb, depth + 1)?;
                if p_idx + 1 < v_tmpl.payload_types.len() {
                  self.emit(Instruction::If(BlockType::Result(ValType::I32)));
                  self.block_depth += 1;
                  open_p_ifs += 1;
                }
              }
              for _ in 0..open_p_ifs {
                self.emit(Instruction::Else);
                self.emit(Instruction::I32Const(0));
                self.emit(Instruction::End);
                self.block_depth -= 1;
              }
            }
            self.emit(Instruction::Else);
          }
          self.emit(Instruction::I32Const(1));
          for _ in 0..open_var_ifs {
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    Err(PerceusCodegenError::new(
      self.owner,
      format!("structural `&=` on type `{ty:?}` is not yet supported in the Perceus RC prototype backend"),
    ))
  }

  fn emit_equals_proc(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("&=", args, 2)?;
    let eff_a = self.effective_type(&args[0]);
    let eff_b = self.effective_type(&args[1]);
    let lhs_ty = wasm_val_type(eff_a.as_ref());
    let rhs_ty = wasm_val_type(eff_b.as_ref());
    if lhs_ty != rhs_ty {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&=` operand type mismatch: {lhs_ty:?} vs {rhs_ty:?}"),
      ));
    }

    let a_own = classify_ownership(eff_a.as_ref());
    let b_own = classify_ownership(eff_b.as_ref());
    if a_own.is_scalar() && b_own.is_scalar() {
      self.emit_expr(&args[0])?;
      self.emit_expr(&args[1])?;
      match lhs_ty {
        ValType::F64 => self.emit(Instruction::F64Eq),
        ValType::I32 => self.emit(Instruction::I32Eq),
        _ => unreachable!(),
      }
      return Ok(());
    }

    self.emit_expr(&args[0])?;
    let a = self.alloc_local(lhs_ty);
    self.emit(Instruction::LocalSet(a));

    self.emit_expr(&args[1])?;
    let b = self.alloc_local(rhs_ty);
    self.emit(Instruction::LocalSet(b));

    let merged_ty = merge_type_evidence(&eff_a, &eff_b);
    self.emit_borrowed_equals(merged_ty.as_ref(), a, b, 0)?;
    let eq_res = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(eq_res));

    if a_own.is_heap_managed() {
      self.emit(Instruction::LocalGet(a));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    if b_own.is_heap_managed() {
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(eq_res));
    Ok(())
  }

  fn emit_static_type_predicate(&mut self, arg: &PerceusExpr, matches_kind: bool) -> Result<(), PerceusCodegenError> {
    self.emit_expr(arg)?;
    if arg.ownership.is_heap_managed() {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }
    self.emit(Instruction::I32Const(i32::from(matches_kind)));
    Ok(())
  }

  fn emit_call_proc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    proc: CalcitProc,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    match proc {
      CalcitProc::NativeAdd => self.emit_f64_binop(args, Instruction::F64Add, "&+"),
      CalcitProc::NativeMinus => {
        if args.len() == 1 {
          self.emit_expr(&args[0])?;
          self.emit(Instruction::F64Neg);
          Ok(())
        } else {
          self.emit_f64_binop(args, Instruction::F64Sub, "&-")
        }
      }
      CalcitProc::NativeMultiply => self.emit_f64_binop(args, Instruction::F64Mul, "&*"),
      CalcitProc::NativeDivide => self.emit_f64_binop(args, Instruction::F64Div, "&/"),
      CalcitProc::Floor => self.emit_f64_unop(args, Instruction::F64Floor, "floor"),
      CalcitProc::Ceil => self.emit_f64_unop(args, Instruction::F64Ceil, "ceil"),
      CalcitProc::Round => self.emit_f64_unop(args, Instruction::F64Nearest, "round"),
      CalcitProc::Sqrt => self.emit_f64_unop(args, Instruction::F64Sqrt, "sqrt"),
      CalcitProc::NativeNumberRem => {
        self.expect_arity("&number:rem", args, 2)?;
        self.emit_expr(&args[0])?;
        let a = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalSet(a));
        self.emit_expr(&args[1])?;
        let b = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalSet(b));
        // a - trunc(a / b) * b
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::F64Div);
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::F64Mul);
        self.emit(Instruction::F64Sub);
        Ok(())
      }
      CalcitProc::NativeNumberFract => {
        self.expect_arity("&number:fract", args, 1)?;
        self.emit_expr(&args[0])?;
        let a = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalTee(a));
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::F64Sub);
        Ok(())
      }
      CalcitProc::NativeLessThan => self.emit_f64_binop(args, Instruction::F64Lt, "&<"),
      CalcitProc::NativeGreaterThan => self.emit_f64_binop(args, Instruction::F64Gt, "&>"),
      CalcitProc::NativeEquals => self.emit_equals_proc(args),
      CalcitProc::Identical => {
        self.expect_arity("identical?", args, 2)?;
        let eff_a = self.effective_type(&args[0]);
        let eff_b = self.effective_type(&args[1]);
        let lhs_ty = wasm_val_type(eff_a.as_ref());
        let rhs_ty = wasm_val_type(eff_b.as_ref());
        if lhs_ty != rhs_ty {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`identical?` operand type mismatch: {lhs_ty:?} vs {rhs_ty:?}"),
          ));
        }
        self.emit_expr(&args[0])?;
        let a = self.alloc_local(lhs_ty);
        self.emit(Instruction::LocalSet(a));
        self.emit_expr(&args[1])?;
        let b = self.alloc_local(rhs_ty);
        self.emit(Instruction::LocalSet(b));

        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        match lhs_ty {
          ValType::F64 => self.emit(Instruction::F64Eq),
          ValType::I32 => self.emit(Instruction::I32Eq),
          _ => unreachable!(),
        }
        let eq_res = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(eq_res));

        if effective_ownership(args[0].ownership, eff_a.as_ref()).is_heap_managed() {
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        if effective_ownership(args[1].ownership, eff_b.as_ref()).is_heap_managed() {
          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        self.emit(Instruction::LocalGet(eq_res));
        Ok(())
      }
      CalcitProc::Not => {
        self.expect_arity("not", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::I32Eqz);
        Ok(())
      }
      CalcitProc::BitAnd => self.emit_i32_bit_binop(args, Instruction::I32And, "bit-and"),
      CalcitProc::BitOr => self.emit_i32_bit_binop(args, Instruction::I32Or, "bit-or"),
      CalcitProc::BitXor => self.emit_i32_bit_binop(args, Instruction::I32Xor, "bit-xor"),
      CalcitProc::BitShl => self.emit_i32_bit_binop(args, Instruction::I32Shl, "bit-shl"),
      CalcitProc::BitShr => self.emit_i32_bit_binop(args, Instruction::I32ShrS, "bit-shr"),
      CalcitProc::BitNot => {
        self.expect_arity("bit-not", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::I32TruncF64S);
        self.emit(Instruction::I32Const(-1));
        self.emit(Instruction::I32Xor);
        self.emit(Instruction::F64ConvertI32S);
        Ok(())
      }
      // String primitives
      CalcitProc::NativeStrConcat => {
        self.expect_arity("&str:concat", args, 2)?;
        self.emit_expr(&args[0])?;
        let a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(a));
        self.emit_expr(&args[1])?;
        let b = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(b));
        self.emit(Instruction::LocalGet(a));
        self.emit(Instruction::LocalGet(b));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        Ok(())
      }
      CalcitProc::NativeStrCount => {
        self.expect_arity("&str:count", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
        Ok(())
      }
      CalcitProc::NativeStrUtf8ByteCount => {
        self.expect_arity("&str:utf8-byte-count", args, 1)?;
        self.emit_expr(&args[0])?;
        let s_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(s_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        let len_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(len_tmp));
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::F64ConvertI32U);
        Ok(())
      }
      CalcitProc::NativeStrEmpty => {
        self.expect_arity("&str:empty?", args, 1)?;
        self.emit_expr(&args[0])?;
        let s_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(s_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Eqz);
        let z_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(z_tmp));
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(z_tmp));
        Ok(())
      }
      // List primitives
      CalcitProc::List => self.emit_list_literal(expr_ty, None, args),
      CalcitProc::NativeListCount => {
        self.expect_arity("&list:count", args, 1)?;
        self.emit_list_count(&args[0])
      }
      CalcitProc::NativeListEmpty => {
        self.expect_arity("&list:empty?", args, 1)?;
        self.emit_list_empty(&args[0])
      }
      CalcitProc::Append | CalcitProc::NativeListAppend => {
        self.expect_arity("append", args, 2)?;
        self.emit_list_push(&args[0], &args[1], false)
      }
      CalcitProc::Prepend | CalcitProc::NativeListPrepend => {
        self.expect_arity("prepend", args, 2)?;
        self.emit_list_push(&args[0], &args[1], true)
      }
      CalcitProc::NativeListNth => {
        self.expect_arity("&list:nth", args, 2)?;
        let xs_eff = self.effective_type(&args[0]);
        let returns_option =
          expr_ty.is_option_type() && extract_list_elem_type(xs_eff.as_ref()).is_none_or(|et| et.as_ref() != expr_ty);
        if returns_option {
          self.emit_list_nth_optional(expr_ty, &args[0], &args[1])
        } else {
          self.emit_list_nth_unchecked(expr_ty, &args[0], &args[1])
        }
      }
      CalcitProc::NativeListFirst => {
        self.expect_arity("&list:first", args, 1)?;
        self.emit_list_edge_optional(expr_ty, &args[0], false)
      }
      CalcitProc::NativeListLast => {
        self.expect_arity("&list:last", args, 1)?;
        self.emit_list_edge_optional(expr_ty, &args[0], true)
      }
      CalcitProc::NativeListRest => {
        self.expect_arity("&list:rest", args, 1)?;
        self.emit_list_rest(expr_ty, &args[0])
      }
      // Static type predicates (e.g. emitted by `nth` / `get` lowering)
      CalcitProc::NumberQuestion => {
        self.expect_arity("number?", args, 1)?;
        let ok = matches!(args[0].ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_));
        self.emit_static_type_predicate(&args[0], ok)
      }
      CalcitProc::BoolQuestion => {
        self.expect_arity("bool?", args, 1)?;
        self.emit_static_type_predicate(&args[0], matches!(args[0].ty.as_ref(), CalcitTypeAnnotation::Bool))
      }
      CalcitProc::StringQuestion => {
        self.expect_arity("string?", args, 1)?;
        self.emit_static_type_predicate(&args[0], matches!(args[0].ty.as_ref(), CalcitTypeAnnotation::String))
      }
      CalcitProc::ListQuestion | CalcitProc::NativeListQ => {
        self.expect_arity("list?", args, 1)?;
        self.emit_static_type_predicate(&args[0], extract_list_elem_type(args[0].ty.as_ref()).is_some())
      }
      CalcitProc::TagQuestion => {
        self.expect_arity("tag?", args, 1)?;
        self.emit_static_type_predicate(&args[0], matches!(args[0].ty.as_ref(), CalcitTypeAnnotation::Tag))
      }
      CalcitProc::NilQuestion => {
        self.expect_arity("nil?", args, 1)?;
        self.emit_static_type_predicate(&args[0], matches!(args[0].ty.as_ref(), CalcitTypeAnnotation::Nil))
      }
      CalcitProc::StructQuestion => {
        self.expect_arity("struct?", args, 1)?;
        let ok = self.registry.resolve_struct_template(None, args[0].ty.as_ref()).is_some();
        self.emit_static_type_predicate(&args[0], ok)
      }
      CalcitProc::EnumQuestion => {
        self.expect_arity("enum?", args, 1)?;
        let ok = self.registry.resolve_enum_template(None, args[0].ty.as_ref()).is_some();
        self.emit_static_type_predicate(&args[0], ok)
      }
      CalcitProc::Unreachable | CalcitProc::NativeUnreachable | CalcitProc::Todo | CalcitProc::Raise => {
        self.emit(Instruction::Unreachable);
        Ok(())
      }
      other => Err(PerceusCodegenError::new(
        self.owner,
        format!("unsupported CalcitProc `{other}` in Perceus RC WASM prototype backend"),
      )),
    }
  }

  fn emit_call_method(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    receiver: &PerceusExpr,
    method: &str,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let recv_eff = self.effective_type(receiver);
    let recv_ty = recv_eff.as_ref();
    if matches!(recv_ty, CalcitTypeAnnotation::String) {
      return match method {
        "len" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_expr(receiver)?;
          self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
          Ok(())
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_call_proc(expr_ty, CalcitProc::NativeStrEmpty, std::slice::from_ref(receiver))
        }
        "concat" => {
          self.expect_arity(".concat", args, 1)?;
          self.emit_expr(receiver)?;
          let a = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(a));
          self.emit_expr(&args[0])?;
          let b = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(b));
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::Call(FN_STR_CONCAT));
          Ok(())
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported String method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if extract_list_elem_type(recv_ty).is_some() {
      return match method {
        "len" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "get" => {
          self.expect_arity(".get", args, 1)?;
          self.emit_list_nth_optional(expr_ty, receiver, &args[0])
        }
        "first" => {
          self.expect_arity(".first", args, 0)?;
          self.emit_list_edge_optional(expr_ty, receiver, false)
        }
        "last" => {
          self.expect_arity(".last", args, 0)?;
          self.emit_list_edge_optional(expr_ty, receiver, true)
        }
        "append" => {
          self.expect_arity(".append", args, 1)?;
          self.emit_list_push(receiver, &args[0], false)
        }
        "prepend" => {
          self.expect_arity(".prepend", args, 1)?;
          self.emit_list_push(receiver, &args[0], true)
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported List method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if let Ok(e_layout) = self.resolve_enum_layout(None, recv_ty, None) {
      match method {
        "some?" | "none?" | "ok?" | "err?" => {
          self.expect_arity(method, args, 0)?;
          let tag_name = method.trim_end_matches('?');
          let v_idx = e_layout
            .resolve_variant_index(&EdnTag::new(tag_name), None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("enum does not have `:{tag_name}` for `.{method}`")))?;
          self.emit_expr(receiver)?;
          let r_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(r_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::I32Const(v_idx as i32));
          self.emit(Instruction::I32Eq);
          let res_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(res_tmp));
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(res_tmp));
          return Ok(());
        }
        "unwrap" | "unwrap-or" => {
          let active_tag = if e_layout.resolve_variant_index(&EdnTag::new("some"), None).is_some() {
            "some"
          } else {
            "ok"
          };
          let v_idx = e_layout
            .resolve_variant_index(&EdnTag::new(active_tag), None)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("enum cannot resolve `:{active_tag}` for `.{method}`")))?;
          let val_ty = wasm_val_type(expr_ty);
          let val_is_heap = classify_ownership(expr_ty).is_heap_managed();

          if method == "unwrap" {
            self.expect_arity(".unwrap", args, 0)?;
            self.emit_expr(receiver)?;
            let r_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalTee(r_tmp));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(val_ty)));
            self.block_depth += 1;
            {
              let v_tmp = self.alloc_local(val_ty);
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit_load_slot(EnumLayout::payload_offset(0), val_ty);
              self.emit(Instruction::LocalSet(v_tmp));
              if val_is_heap {
                self.emit(Instruction::LocalGet(v_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
              }
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              self.emit(Instruction::LocalGet(v_tmp));
            }
            self.emit(Instruction::Else);
            self.emit(Instruction::Unreachable);
            self.emit(Instruction::End);
            self.block_depth -= 1;
            return Ok(());
          } else {
            self.expect_arity(".unwrap-or", args, 1)?;
            let def_eff = self.effective_type(&args[0]);
            let def_is_heap = effective_ownership(args[0].ownership, def_eff.as_ref()).is_heap_managed();
            self.emit_expr(receiver)?;
            let r_tmp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalSet(r_tmp));
            self.emit_expr(&args[0])?;
            let def_tmp = self.alloc_local(val_ty);
            self.emit(Instruction::LocalSet(def_tmp));

            self.emit(Instruction::LocalGet(r_tmp));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(val_ty)));
            self.block_depth += 1;
            {
              let v_tmp = self.alloc_local(val_ty);
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit_load_slot(EnumLayout::payload_offset(0), val_ty);
              self.emit(Instruction::LocalSet(v_tmp));
              if val_is_heap {
                self.emit(Instruction::LocalGet(v_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
              }
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              if def_is_heap {
                self.emit(Instruction::LocalGet(def_tmp));
                self.emit(Instruction::Call(FN_RC_DROP));
              }
              self.emit(Instruction::LocalGet(v_tmp));
            }
            self.emit(Instruction::Else);
            {
              self.emit(Instruction::LocalGet(r_tmp));
              self.emit(Instruction::Call(FN_RC_DROP));
              self.emit(Instruction::LocalGet(def_tmp));
            }
            self.emit(Instruction::End);
            self.block_depth -= 1;
            return Ok(());
          }
        }
        _ => {}
      }
    }

    Err(PerceusCodegenError::new(
      self.owner,
      format!("unsupported method call `.{method}` in Perceus RC WASM prototype backend"),
    ))
  }

  fn emit_core_call(&mut self, expr_ty: &CalcitTypeAnnotation, name: &str, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    match name {
      "&<=" | "<=" => self.emit_f64_binop(args, Instruction::F64Le, name),
      "&>=" | ">=" => self.emit_f64_binop(args, Instruction::F64Ge, name),
      "&!=" | "!=" => {
        self.emit_equals_proc(args)?;
        self.emit(Instruction::I32Eqz);
        Ok(())
      }
      "+" => self.emit_f64_binop(args, Instruction::F64Add, "+"),
      "-" => self.emit_call_proc(expr_ty, CalcitProc::NativeMinus, args),
      "*" => self.emit_f64_binop(args, Instruction::F64Mul, "*"),
      "/" => self.emit_f64_binop(args, Instruction::F64Div, "/"),
      "<" => self.emit_f64_binop(args, Instruction::F64Lt, "<"),
      ">" => self.emit_f64_binop(args, Instruction::F64Gt, ">"),
      "=" => self.emit_equals_proc(args),
      "inc" => {
        self.expect_arity("inc", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::F64Const(Ieee64::from(1.0)));
        self.emit(Instruction::F64Add);
        Ok(())
      }
      "dec" => {
        self.expect_arity("dec", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::F64Const(Ieee64::from(1.0)));
        self.emit(Instruction::F64Sub);
        Ok(())
      }
      "negate" => {
        self.expect_arity("negate", args, 1)?;
        self.emit_expr(&args[0])?;
        self.emit(Instruction::F64Neg);
        Ok(())
      }
      "count" => {
        self.expect_arity("count", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        let recv_ty = recv_eff.as_ref();
        if matches!(recv_ty, CalcitTypeAnnotation::String) {
          self.emit_expr(&args[0])?;
          self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
          Ok(())
        } else if extract_list_elem_type(recv_ty).is_some() {
          self.emit_list_count(&args[0])
        } else if let Ok(s_layout) = self.resolve_struct_layout(None, recv_ty, None) {
          let field_count = s_layout.fields.len() as f64;
          self.emit_expr(&args[0])?;
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::F64Const(Ieee64::from(field_count)));
          Ok(())
        } else if let Ok(e_layout) = self.resolve_enum_layout(None, recv_ty, None) {
          self.emit_expr(&args[0])?;
          let r_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(r_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          let tag_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(tag_tmp));
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));

          let mut open_ifs = 0usize;
          for (v_idx, v_layout) in e_layout.variants.iter().enumerate() {
            self.emit(Instruction::LocalGet(tag_tmp));
            self.emit(Instruction::I32Const(v_idx as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Result(ValType::F64)));
            self.block_depth += 1;
            open_ifs += 1;
            self.emit(Instruction::F64Const(Ieee64::from((1 + v_layout.payloads.len()) as f64)));
            self.emit(Instruction::Else);
          }
          self.emit(Instruction::F64Const(Ieee64::from(1.0)));
          for _ in 0..open_ifs {
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          Ok(())
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `count` receiver type `{recv_ty:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "empty?" => {
        self.expect_arity("empty?", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        let recv_ty = recv_eff.as_ref();
        if matches!(recv_ty, CalcitTypeAnnotation::String) {
          self.emit_call_proc(expr_ty, CalcitProc::NativeStrEmpty, args)
        } else if extract_list_elem_type(recv_ty).is_some() {
          self.emit_list_empty(&args[0])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `empty?` receiver type `{recv_ty:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "append" => {
        self.expect_arity("append", args, 2)?;
        self.emit_list_push(&args[0], &args[1], false)
      }
      "prepend" => {
        self.expect_arity("prepend", args, 2)?;
        self.emit_list_push(&args[0], &args[1], true)
      }
      "nth" | "get" => {
        self.expect_arity(name, args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_nth_optional(expr_ty, &args[0], &args[1])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `{name}` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "first" => {
        self.expect_arity("first", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_edge_optional(expr_ty, &args[0], false)
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `first` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "last" => {
        self.expect_arity("last", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_edge_optional(expr_ty, &args[0], true)
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `last` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "option:some?" | "option:none?" | "option:unwrap" | "option:unwrap-or" | "result:ok?" | "result:err?" | "result:unwrap"
      | "result:unwrap-or" => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`calcit.core/{name}` requires a receiver argument"),
          ));
        }
        let method = name.split_once(':').map(|(_, m)| m).unwrap_or(name);
        self.emit_call_method(expr_ty, &args[0], method, &args[1..])
      }
      _ => Err(PerceusCodegenError::new(
        self.owner,
        format!("unsupported calcit.core direct call `calcit.core/{name}` in Perceus RC WASM prototype backend"),
      )),
    }
  }

  fn expect_arity(&self, op: &str, args: &[PerceusExpr], expected: usize) -> Result<(), PerceusCodegenError> {
    if args.len() != expected {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`{op}` expects {expected} arguments, got {}", args.len()),
      ));
    }
    Ok(())
  }

  fn emit_f64_unop(&mut self, args: &[PerceusExpr], op: Instruction<'static>, name: &str) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 1)?;
    self.emit_expr(&args[0])?;
    self.emit(op);
    Ok(())
  }

  fn emit_f64_binop(&mut self, args: &[PerceusExpr], op: Instruction<'static>, name: &str) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 2)?;
    self.emit_expr(&args[0])?;
    self.emit_expr(&args[1])?;
    self.emit(op);
    Ok(())
  }

  fn emit_i32_bit_binop(&mut self, args: &[PerceusExpr], op: Instruction<'static>, name: &str) -> Result<(), PerceusCodegenError> {
    self.expect_arity(name, args, 2)?;
    self.emit_expr(&args[0])?;
    self.emit(Instruction::I32TruncF64S);
    self.emit_expr(&args[1])?;
    self.emit(Instruction::I32TruncF64S);
    self.emit(op);
    self.emit(Instruction::F64ConvertI32S);
    Ok(())
  }

  fn finish(self) -> Function {
    let mut locals_rle: Vec<(u32, ValType)> = Vec::new();
    for ty in self.extra_locals {
      if let Some((count, last_ty)) = locals_rle.last_mut()
        && *last_ty == ty
      {
        *count += 1;
      } else {
        locals_rle.push((1, ty));
      }
    }
    let mut func = Function::new(locals_rle);
    for instr in self.instrs {
      func.instruction(&instr);
    }
    func.instruction(&Instruction::End);
    func
  }
}

fn compile_perceus_fn(
  owner: &str,
  perceus_fn: &PerceusFn,
  registry: &TypeRegistry,
  user_fns: &HashMap<(String, String), UserFnInfo>,
) -> Result<Function, PerceusCodegenError> {
  let mut cg = FnCodegen::new(owner, perceus_fn, registry, user_fns);
  let has_recur = perceus_fn.body.iter().any(expr_contains_recur);
  if has_recur {
    let ret_ty = wasm_val_type(perceus_fn.return_ty.as_ref());
    cg.emit(Instruction::Loop(BlockType::Result(ret_ty)));
    cg.block_depth += 1;
    cg.recur_loop_depth = Some(cg.block_depth);
    cg.emit_sequence(&perceus_fn.body)?;
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  } else {
    cg.emit_sequence(&perceus_fn.body)?;
  }
  Ok(cg.finish())
}

fn expr_contains_recur(expr: &PerceusExpr) -> bool {
  match &expr.kind {
    PerceusExprKind::Recur(_) => true,
    PerceusExprKind::Dup { body, .. } | PerceusExprKind::Drop { body, .. } | PerceusExprKind::DropReuse { body, .. } => {
      expr_contains_recur(body)
    }
    PerceusExprKind::Let { init, body, .. } => expr_contains_recur(init) || body.iter().any(expr_contains_recur),
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_contains_recur(cond) || expr_contains_recur(then_branch) || expr_contains_recur(else_branch),
    PerceusExprKind::Do(items) => items.iter().any(expr_contains_recur),
    PerceusExprKind::Match { scrutinee, arms, .. } => {
      expr_contains_recur(scrutinee) || arms.iter().any(|arm| expr_contains_recur(&arm.body))
    }
    _ => false,
  }
}

fn expr_kind_name(kind: &PerceusExprKind) -> &'static str {
  match kind {
    PerceusExprKind::Dup { .. } => "Dup",
    PerceusExprKind::Drop { .. } => "Drop",
    PerceusExprKind::DropReuse { .. } => "DropReuse",
    PerceusExprKind::ReuseAlloc { .. } => "ReuseAlloc",
    PerceusExprKind::Literal(_) => "Literal",
    PerceusExprKind::Local { .. } => "Local",
    PerceusExprKind::GlobalRef { .. } => "GlobalRef",
    PerceusExprKind::Let { .. } => "Let",
    PerceusExprKind::If { .. } => "If",
    PerceusExprKind::Recur(_) => "Recur",
    PerceusExprKind::CallDirect { .. } => "CallDirect",
    PerceusExprKind::CallProc { .. } => "CallProc",
    PerceusExprKind::CallDynamic { .. } => "CallDynamic",
    PerceusExprKind::CallMethod { .. } => "CallMethod",
    PerceusExprKind::TraitCall { .. } => "TraitCall",
    PerceusExprKind::StructConstruct { .. } => "StructConstruct",
    PerceusExprKind::StructFieldGet { .. } => "StructFieldGet",
    PerceusExprKind::StructFieldUpdate { .. } => "StructFieldUpdate",
    PerceusExprKind::EnumConstruct { .. } => "EnumConstruct",
    PerceusExprKind::Match { .. } => "Match",
    PerceusExprKind::ListLiteral { .. } => "ListLiteral",
    PerceusExprKind::MapLiteral { .. } => "MapLiteral",
    PerceusExprKind::SetLiteral { .. } => "SetLiteral",
    PerceusExprKind::TypeValue(_) => "TypeValue",
    PerceusExprKind::DynBox { .. } => "DynBox",
    PerceusExprKind::AnyBox { .. } => "AnyBox",
    PerceusExprKind::AnyDowncast { .. } => "AnyDowncast",
    PerceusExprKind::Lambda { .. } => "Lambda",
    PerceusExprKind::ResetRef { .. } => "ResetRef",
    PerceusExprKind::Do(_) => "Do",
    PerceusExprKind::Opaque(_) => "Opaque",
  }
}

// ---------------------------------------------------------------------------
// End-to-End Wasmtime Execution Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::call_stack::CallStackList;
  use calcit_core::perceus_rc::{lower_perceus_program, verify_perceus_program};
  use calcit_core::program;
  use calcit_core::runner::preprocess;
  use calcit_core::typed_ir::lower_compiled_program;
  use std::cell::RefCell;
  use wasmtime::{Engine, Instance, Module as WasmModule, Store};

  struct RunMetrics {
    result: f64,
    live_allocs: i32,
    total_allocs: i32,
    reuse_hits: i32,
    heap_ptr: i32,
  }

  fn compile_snapshot_to_perceus(snapshot_text: &str, ns: &str, defs: &[&str]) -> PerceusProgram {
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = calcit_core::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      calcit_core::calcit::CORE_NS,
      calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in defs {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "unexpected preprocess warnings in {ns}: {project_warnings:?}"
    );

    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    let perceus = lower_perceus_program(&typed);
    verify_perceus_program(&perceus).expect("Perceus IR verification must succeed");
    perceus
  }

  fn run_wasm_main_f64(wasm_bytes: &[u8]) -> RunMetrics {
    let engine = Engine::default();
    let module = WasmModule::new(&engine, wasm_bytes).expect("compile wasm module in wasmtime");
    let mut store = Store::new(&engine, ());
    let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm module");

    let main_fn = instance
      .get_typed_func::<(), f64>(&mut store, "main")
      .expect("get exported main () -> f64");
    let result = main_fn.call(&mut store, ()).expect("execute main");

    let live_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
      .expect("get __perceus_live_allocs")
      .call(&mut store, ())
      .expect("call __perceus_live_allocs");
    let total_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
      .expect("get __perceus_total_allocs")
      .call(&mut store, ())
      .expect("call __perceus_total_allocs");
    let reuse_hits = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_reuse_hits")
      .expect("get __perceus_reuse_hits")
      .call(&mut store, ())
      .expect("call __perceus_reuse_hits");
    let heap_ptr = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_heap_ptr")
      .expect("get __perceus_heap_ptr")
      .call(&mut store, ())
      .expect("call __perceus_heap_ptr");

    RunMetrics {
      result,
      live_allocs,
      total_allocs,
      reuse_hits,
      heap_ptr,
    }
  }

  #[test]
  fn scalar_arithmetic_and_recur_loop_zero_allocs() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-scalar)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.scalar/main!) (:mode :native) (:reload-fn 'demo.scalar/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.scalar
    %{} 'FileEntry
      :defs $ {}
        'sum-to $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-to (n acc)
            if (&<= n 0) acc
              recur (&- n 1) (&+ acc n)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            sum-to 1000 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.scalar
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.scalar", &["sum-to", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.scalar".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit scalar wasm");

    let metrics = run_wasm_main_f64(&wasm);
    assert_eq!(metrics.result, 500_500.0);
    assert_eq!(metrics.total_allocs, 0);
    assert_eq!(metrics.live_allocs, 0);
    assert_eq!(metrics.reuse_hits, 0);
  }

  #[test]
  fn struct_update_recur_loop_100k_proves_o1_inplace_reuse_and_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-struct-loop)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.loop/main!) (:mode :native) (:reload-fn 'demo.loop/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.loop
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'step-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn step-point (n p)
            if (&<= n 0) p
              recur (&- n 1) (&struct:assoc p :x (&+ (:x p) 1))
          :examples $ []
          :schema $ quote $ Fn Number Point (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p $ Point :x 0 :y 1
                final-p $ step-point 100000 p
              :x final-p
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.loop
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.loop", &["Point", "step-point", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.loop".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit struct loop wasm");

    let metrics = run_wasm_main_f64(&wasm);
    assert_eq!(metrics.result, 100_000.0);
    assert!(
      metrics.reuse_hits >= 99_999,
      "expected >= 99999 in-place reuse hits, got {}",
      metrics.reuse_hits
    );
    assert!(
      metrics.total_allocs <= 2,
      "expected O(1) total allocations (<= 2), got {}",
      metrics.total_allocs
    );
    assert_eq!(metrics.live_allocs, 0, "expected zero leaked allocations after drop");
  }

  #[test]
  fn shared_aliased_struct_update_allocates_fresh_copy_and_drops_cleanly() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-shared)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.shared/main!) (:mode :native) (:reload-fn 'demo.shared/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.shared
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'bump-x $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bump-x (p dx)
            &struct:assoc p :x (&+ (:x p) dx)
          :examples $ []
          :schema $ quote $ Fn Point Number (-> Point)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p1 $ Point :x 10 :y 5
                p2 $ bump-x p1 32
                p3 $ &struct:assoc p1 :y 100
              &+ (&+ (:x p1) (:x p2)) (&+ (:y p1) (:y p3))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.shared
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.shared", &["Point", "bump-x", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.shared".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit shared struct wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // p1 = (10, 5), p2 = (42, 5), p3 = (10, 100) => (10 + 42) + (5 + 100) = 157
    assert_eq!(metrics.result, 157.0);
    assert_eq!(metrics.total_allocs, 3, "p1, p2 (rc>1 copy in bump-x), and p3 must each allocate");
    assert_eq!(metrics.reuse_hits, 0, "aliased p1 must never be mutated in place");
    assert_eq!(metrics.live_allocs, 0, "all three structs must be freed with zero leaks");
  }

  #[test]
  fn nominal_enum_match_destructuring_and_last_use_reuse_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-enum)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.enum/main!) (:mode :native) (:reload-fn 'demo.enum/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.enum
    %{} 'FileEntry
      :defs $ {}
        'Shape $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Shape (:circle Number) (:rect Number Number)
          :examples $ []
          :schema nil
        'evolve $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn evolve (n s)
            if (&<= n 0) s
              let
                  next-s $ match s
                    (:circle r) (Shape :rect r (&+ r 1))
                    (:rect w h) (Shape :circle (&+ w h))
                recur (&- n 1) next-s
          :examples $ []
          :schema $ quote $ Fn Number Shape (-> Shape)
        'area-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn area-score (s)
            match s
              (:circle r) (&* r 10)
              (:rect w h) (&+ w h)
          :examples $ []
          :schema $ quote $ Fn Shape (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s0 $ Shape :circle 1
                s1 $ evolve 10 s0
              area-score s1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.enum
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.enum", &["Shape", "evolve", "area-score", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.enum".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit enum wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // Trace:
    // n=10: circle(1) -> rect(1, 2)
    // n=9:  rect(1, 2) -> circle(3)
    // n=8:  circle(3) -> rect(3, 4)
    // n=7:  rect(3, 4) -> circle(7)
    // n=6:  circle(7) -> rect(7, 8)
    // n=5:  rect(7, 8) -> circle(15)
    // n=4:  circle(15) -> rect(15, 16)
    // n=3:  rect(15, 16) -> circle(31)
    // n=2:  circle(31) -> rect(31, 32)
    // n=1:  rect(31, 32) -> circle(63)
    // area-score(circle(63)) = 630
    assert_eq!(metrics.result, 630.0);
    assert_eq!(metrics.total_allocs, 1, "single Shape cell reused across all 10 enum transitions");
    assert_eq!(
      metrics.reuse_hits, 10,
      "every match-arm enum reconstruction should hit in-place reuse"
    );
    assert_eq!(metrics.live_allocs, 0, "expected zero leaked enum allocations");
  }

  #[test]
  fn nested_heap_struct_recursive_drop_and_freelist_reclamation() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-nested)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.nested/main!) (:mode :native) (:reload-fn 'demo.nested/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.nested
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'Segment $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Segment (:a Point) (:b Point)
          :examples $ []
          :schema nil
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                p1 $ Point :x 2 :y 3
                p2 $ Point :x 10 :y 20
                seg $ Segment :a p1 :b p2
                seg2 $ &struct:assoc seg :a (Point :x 5 :y 6)
              &+ (:x (:a seg2)) (:y (:b seg2))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nested
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.nested", &["Point", "Segment", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.nested".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit nested struct wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // seg2.a.x (5) + seg2.b.y (20) = 25
    assert_eq!(metrics.result, 25.0);
    assert_eq!(metrics.reuse_hits, 1, "seg should be reused in place while dropping old child p1");
    assert_eq!(metrics.live_allocs, 0, "recursive drop must reclaim Segment and both child Points");
  }

  #[test]
  fn unsupported_expr_returns_structured_error() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-unsupported)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.unsup/main!) (:mode :native) (:reload-fn 'demo.unsup/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.unsup
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            sin 1
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.unsup
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.unsup", &["main!"]);
    let err = emit_perceus_program_to_wasm(&perceus, &PerceusWasmOptions::default())
      .expect_err("expected structured error for unsupported proc");
    assert!(
      err.context.contains("demo.unsup/main!"),
      "error context should name the failing function: {err}"
    );
  }

  #[test]
  fn freelist_reclamation_keeps_heap_ptr_bounded_over_10k_fresh_allocs() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-freelist)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.freelist/main!) (:mode :native) (:reload-fn 'demo.freelist/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.freelist
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'alloc-and-sum $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn alloc-and-sum (n acc)
            if (&<= n 0) acc
              let
                  p $ Point :x n :y 1
                recur (&- n 1) (&+ acc (:x p))
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            alloc-and-sum 10000 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.freelist
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.freelist", &["Point", "alloc-and-sum", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.freelist".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit freelist wasm");

    let metrics = run_wasm_main_f64(&wasm);
    assert_eq!(metrics.result, 50_005_000.0);
    assert_eq!(metrics.total_allocs, 10_000);
    assert_eq!(metrics.live_allocs, 0);
    // Only a single 24-byte cell should ever be bump-allocated; the other 9,999
    // allocations recycle that exact cell via the size-class free list!
    assert_eq!(
      metrics.heap_ptr,
      HEAP_BASE + 24,
      "free-list recycling must keep bump heap_ptr at exactly 1 cell (24 bytes)"
    );
  }

  #[test]
  fn enum_with_heap_payload_drops_children_on_reuse_and_final_drop() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-enum-heap)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.enumheap/main!) (:mode :native) (:reload-fn 'demo.enumheap/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.enumheap
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'MaybePoint $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum MaybePoint (:none) (:some Point)
          :examples $ []
          :schema nil
        'replace-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn replace-point (m)
            match m
              (:some p) (MaybePoint :some (Point :x (&+ (:x p) 10) :y (:y p)))
              (:none) (MaybePoint :none)
          :examples $ []
          :schema $ quote $ Fn MaybePoint (-> MaybePoint)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m1 $ MaybePoint :some (Point :x 5 :y 7)
                m2 $ replace-point m1
              match m2
                (:some p) (&+ (:x p) (:y p))
                (:none) 0
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.enumheap
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.enumheap", &["Point", "MaybePoint", "replace-point", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.enumheap".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit enum heap payload wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // (5 + 10) + 7 = 22
    assert_eq!(metrics.result, 22.0);
    assert_eq!(metrics.reuse_hits, 1, "MaybePoint cell should be reused in place");
    assert_eq!(
      metrics.live_allocs, 0,
      "both Point payloads and MaybePoint must be freed with zero leaks"
    );
  }

  #[test]
  fn utf8_string_concat_equals_count_empty_and_freelist_loop_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-strings)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.str/main!) (:mode :native) (:reload-fn 'demo.str/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.str
    %{} 'FileEntry
      :defs $ {}
        'concat-check-loop $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn concat-check-loop (n hits)
            if (&<= n 0) hits
              let
                  s1 $ &str:concat |item- |ok
                  s2 $ &str:concat |item $ &str:concat |- |ok
                  matched $ if (= s1 s2) 1 0
                recur (&- n 1) (&+ hits matched)
          :examples $ []
          :schema $ quote $ Fn Number Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                loop-hits $ concat-check-loop 2000 0
                unicode $ &str:concat "|A😀" "|𠮷"
                u-chars $ count unicode
                empty-ok $ if (empty? |) 10 0
                non-empty-ok $ if (empty? |x) 0 20
              &+ loop-hits (&+ u-chars (&+ empty-ok non-empty-ok))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.str
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.str", &["concat-check-loop", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.str".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit string Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // 2000 loop matches + 3 Unicode scalar chars ("A😀𠮷") + 10 + 20 = 2033
    assert_eq!(metrics.result, 2033.0);
    assert!(metrics.total_allocs > 10_000, "expected dynamic string allocations in loop");
    assert!(
      metrics.heap_ptr < HEAP_BASE + 512,
      "free-list recycling must keep string bump heap_ptr bounded (< {} bytes), got {}",
      HEAP_BASE + 512,
      metrics.heap_ptr
    );
    assert_eq!(metrics.live_allocs, 0, "all dynamic and literal strings must be freed");
  }

  #[test]
  fn list_of_points_and_strings_count_nth_option_and_recursive_drop_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-lists)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.list/main!) (:mode :native) (:reload-fn 'demo.list/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.list
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'score-point-opt $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn score-point-opt (opt)
            match opt
              (:some p) (&+ (:x p) (:y p))
              (:none) -1
          :examples $ []
          :schema $ quote $ Fn (Option Point) (-> Number)
        'score-str-opt $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn score-str-opt (opt)
            match opt
              (:some s) (if (= s "|β🚀") (count s) 0)
              (:none) 5
          :examples $ []
          :schema $ quote $ Fn (Option String) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                pts $ [] (Point :x 3 :y 4) (Point :x 10 :y 20)
                words $ [] |alpha "|β🚀" |gamma
                empty-pts $ assert-type ([]) (List Point)
                c1 $ count pts
                c2 $ &list:count words
                e-score $ if (empty? empty-pts) (if (empty? words) 0 100) 0
                p-hit $ score-point-opt (nth pts 1)
                p-miss $ score-point-opt (nth pts 9)
                s-hit $ score-str-opt (nth words 1)
                s-miss $ score-str-opt (nth words 5)
                raw-p0 $ :x (&list:nth pts 0)
              &+ (&+ c1 c2) (&+ e-score (&+ (&+ p-hit p-miss) (&+ (&+ s-hit s-miss) raw-p0)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.list
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.list", &["Point", "score-point-opt", "score-str-opt", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.list".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit list Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // c1 (2) + c2 (3) + e-score (100) + p-hit (30) + p-miss (-1) + s-hit (2) + s-miss (5) + raw-p0 (3) = 144
    assert_eq!(metrics.result, 144.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "List<Point>, List<String>, Option wrappers, and all nested heap children must drop to 0"
    );
  }

  #[test]
  fn list_prepend_append_inplace_reuse_and_shared_aliasing_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-list-reuse)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.listreuse/main!) (:mode :native) (:reload-fn 'demo.listreuse/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.listreuse
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'build-words $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn build-words (n xs)
            if (&<= n 0) xs
              let
                  xs1 $ append xs (&str:concat |w |!)
                  xs2 $ prepend xs1 |head
                recur (&- n 1) xs2
          :examples $ []
          :schema $ quote $ Fn Number (List String) (-> (List String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                words $ build-words 20 ([] |seed)
                w-len $ count words
                base $ [] (Point :x 1 :y 2)
                left $ prepend base (Point :x 10 :y 20)
                right $ append base (Point :x 30 :y 40)
                shared-sum $ &+ (:x (&list:nth base 0)) (&+ (:x (&list:nth left 0)) (:x (&list:nth right 1)))
              &+ w-len shared-sum
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.listreuse
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.listreuse", &["Point", "build-words", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.listreuse".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit list reuse Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // w-len = 1 + 20 * 2 = 41; shared-sum = 1 + 10 + 30 = 41; total = 82
    assert_eq!(metrics.result, 82.0);
    assert!(
      metrics.reuse_hits >= 30,
      "uniquely owned List<String> growth should hit rc==1 in-place append/prepend reuse, got {}",
      metrics.reuse_hits
    );
    assert_eq!(
      metrics.live_allocs, 0,
      "all grown and shared List<String>/List<Point> buffers and elements must drop to 0"
    );
  }

  #[test]
  fn result_and_option_let_question_pipelines_drop_ok_and_err_payloads_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-result-pipeline)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.result/main!) (:mode :native) (:reload-fn 'demo.result/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.result
    %{} 'FileEntry
      :defs $ {}
        'Point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Point (:x Number) (:y Number)
          :examples $ []
          :schema nil
        'parse-point $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn parse-point (v)
            if (&< v 0)
              Result :err |negative-coord
              Result :ok (Point :x v :y (&* v 2))
          :examples $ []
          :schema $ quote $ Fn Number (-> (Result Point String))
        'shift-checked $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn shift-checked (p limit)
            if (&> (:x p) limit)
              Result :err (&str:concat |exceeded- |limit)
              Result :ok (&struct:assoc p :x (&+ (:x p) 5))
          :examples $ []
          :schema $ quote $ Fn Point Number (-> (Result Point String))
        'run-pipeline $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn run-pipeline (v limit)
            let?
                p1 $ parse-point v
                p2 $ shift-checked p1 limit
              Result :ok (&struct:assoc p2 :y (&+ (:y p2) 1))
          :examples $ []
          :schema $ quote $ Fn Number Number (-> (Result Point String))
        'eval-result $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-result (res)
            match res
              (:ok p) (&+ (:x p) (:y p))
              (:err msg)
                if (= msg |negative-coord) -10
                  if (= msg |exceeded-limit) (&- 0 (count msg)) -999
          :examples $ []
          :schema $ quote $ Fn (Result Point String) (-> Number)
        'opt-chain $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn opt-chain (flag)
            let-some?
                a $ if flag (Some 12) None
                label $ if flag (Some |ok!) None
              Some (&+ a (count label))
          :examples $ []
          :schema $ quote $ Fn Bool (-> (Option Number))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                r-ok $ eval-result (run-pipeline 10 50)
                r-err1 $ eval-result (run-pipeline -4 50)
                r-err2 $ eval-result (run-pipeline 80 50)
                o1 $ match (opt-chain true)
                  (:some n) n
                  (:none) 0
                o2 $ match (opt-chain false)
                  (:some n) n
                  (:none) 7
              &+ (&+ r-ok (&+ r-err1 r-err2)) (&+ o1 o2)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.result
"#;
    let perceus = compile_snapshot_to_perceus(
      snapshot,
      "demo.result",
      &[
        "Point",
        "parse-point",
        "shift-checked",
        "run-pipeline",
        "eval-result",
        "opt-chain",
        "main!",
      ],
    );
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.result".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit Result/Option pipeline Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // r-ok: (10 + 5) + (20 + 1) = 36
    // r-err1: -10 ("negative-coord")
    // r-err2: -14 (-count("exceeded-limit"))
    // o1: 12 + 3 = 15
    // o2: 7
    // total = 36 - 10 - 14 + 15 + 7 = 34
    assert_eq!(metrics.result, 34.0);
    assert!(
      metrics.reuse_hits > 0,
      "expected in-place Struct/Enum cell reuse across Result/Point pipeline"
    );
    assert_eq!(
      metrics.live_allocs, 0,
      "both :ok Point payloads and :err String payloads must be dropped with zero leaks"
    );
  }

  #[test]
  fn structural_equals_and_methods_on_nested_string_list_option_result_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-methods-eq)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.methods/main!) (:mode :native) (:reload-fn 'demo.methods/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.methods
    %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Number)
          :examples $ []
          :schema nil
        'fallible-user $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn fallible-user (ok?)
            if ok?
              Result :ok $ User :name (&str:concat |ada |-ok) :score 5
              Result :err (&str:concat |bad |-user)
          :examples $ []
          :schema $ quote $ Fn Bool (-> (Result User String))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                u1 $ User :name (&str:concat |ada |-1) :score 10
                u2 $ &struct:assoc u1 :name (&str:concat |ada |-2)
                u-eq $ if (= u2 (User :name |ada-2 :score 10)) 1 0
                xs $ [] |a |b |c
                tail-xs $ rest xs
                tail-ok $ if (= tail-xs ([] |b |c)) 2 0
                first-ok $ if (= (.unwrap-or (&list:first tail-xs) |none) |b) 4 0
                last-ok $ if (= (.unwrap-or (&list:last tail-xs) |none) |c) 8 0
                opt-eq $ if (= (Some |hi) (Some (&str:concat |h |i))) 16 0
                opt-ne $ if (= (Some |hi) (assert-type None (Option String))) 0 32
                num-opt $ .unwrap (if false None (Some 64))
                str-opt-ok $ if (= (.unwrap (if false None (Some (&str:concat |z |!)))) |z!) 128 0
                dyn-xs $ if false ([]) ([] (&str:concat |a |1) (&str:concat |b |2))
                dyn-nth-ok $ if (= (.unwrap-or (nth dyn-xs 1) |none) |b2) 256 0
                dyn-rest-ok $ if (= (rest dyn-xs) ([] |b2)) 512 0
                res-err-eq $ if
                  =
                    let? ((u (fallible-user false))) (Result :ok u)
                    let? ((u (fallible-user false))) (Result :ok u)
                  , 1024 0
              &+
                &+ (&+ u-eq tail-ok) (&+ first-ok last-ok)
                &+
                  &+ (&+ opt-eq opt-ne) (&+ num-opt str-opt-ok)
                  &+ (&+ dyn-nth-ok dyn-rest-ok) res-err-eq
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.methods
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.methods", &["User", "fallible-user", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.methods".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit structural equals & methods Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // 1 + 2 + 4 + 8 + 16 + 32 + 64 + 128 + 256 + 512 + 1024 = 2047
    assert_eq!(metrics.result, 2047.0);
    assert!(metrics.reuse_hits >= 1, "expected User struct in-place reuse");
    assert_eq!(metrics.live_allocs, 0, "expected zero leaked heap allocations");
  }
}
