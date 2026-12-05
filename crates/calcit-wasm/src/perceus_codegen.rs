//! Linear-memory Perceus RC WebAssembly codegen backend (#3234).
//!
//! Compiles a verified [`calcit_core::perceus_rc::PerceusProgram`] directly to a
//! standalone WebAssembly binary module (`.wasm`) using `wasm-encoder`, with:
//!
//! - Unboxed scalars (`f64` for `Number`/`Numeric`, `i32` for `Bool`/`Tag`/`Unit`/`Nil`).
//! - 8-byte aligned linear-memory heap objects with header `[rc: i32, kind_and_size: i32, payload...]`.
//! - Size-class segregated free-list + bump allocator (`$alloc`, `$free`).
//! - Exact Perceus reference counting (`$rc_dup`, `$rc_drop`, `$rc_drop_children`),
//!   in-place reuse (`$rc_drop_reuse`, `$alloc_reuse`), and tail-loop `Recur` lowering.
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
  BlockType, CodeSection, ConstExpr, ExportKind, ExportSection, Function, FunctionSection, GlobalSection, GlobalType, Ieee64,
  Instruction, MemArg, MemorySection, MemoryType, Module, TypeSection, ValType,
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

  // Runtime function indices (fixed slots 0..10):
  // 0: $alloc(bytes: i32) -> i32
  // 1: $free(ptr: i32)
  // 2: $rc_dup(ptr: i32)
  // 3: $rc_drop_children(ptr: i32)
  // 4: $rc_drop(ptr: i32)
  // 5: $rc_drop_reuse(ptr: i32) -> i32
  // 6: $alloc_reuse(reuse_ptr: i32, bytes: i32) -> i32
  // 7: $__perceus_live_allocs() -> i32
  // 8: $__perceus_total_allocs() -> i32
  // 9: $__perceus_reuse_hits() -> i32
  // 10: $__perceus_heap_ptr() -> i32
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

  // Emit runtime function bodies (0..10).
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

  // Emit user function bodies.
  for (ns, def_name, perceus_fn) in &fn_entries {
    let owner = format!("{ns}/{def_name}");
    let wasm_fn = compile_perceus_fn(&owner, perceus_fn, &registry, &user_fn_map)?;
    code_sec.function(&wasm_fn);
  }

  // Memory section.
  let mut mem_sec = MemorySection::new();
  mem_sec.memory(MemoryType {
    minimum: options.initial_memory_pages.unwrap_or(16),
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
    &ConstExpr::i32_const(HEAP_BASE),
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
const HEAP_BASE: i32 = 1024;
const MIN_ALLOC_BYTES: i32 = 16;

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
const RUNTIME_FN_COUNT: u32 = 11;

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

#[derive(Default)]
struct TypeRegistry {
  next_desc_id: i32,
  struct_keys: BTreeMap<String, usize>,
  structs: Vec<StructLayout>,
  enum_keys: BTreeMap<String, usize>,
  enums: Vec<EnumLayout>,
  tag_ids: BTreeMap<String, i32>,
}

impl TypeRegistry {
  fn alloc_desc_id(&mut self) -> i32 {
    self.next_desc_id += 1;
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

  fn struct_key(def: &CalcitStructDef) -> String {
    let base = def.definition_ref.as_deref().unwrap_or_else(|| def.name.ref_str());
    let fields: Vec<&str> = def.fields.iter().map(|t| t.ref_str()).collect();
    format!("struct:{base}:{}", fields.join(","))
  }

  fn enum_key(def: &CalcitEnumDef) -> String {
    let base = def.definition_ref().map(|s| s.as_ref()).unwrap_or_else(|| def.name().ref_str());
    let variants: Vec<&str> = def.variants().iter().map(|v| v.tag.ref_str()).collect();
    format!("enum:{base}:{}", variants.join(","))
  }

  fn register_struct(&mut self, def: &CalcitStructDef) -> usize {
    let key = Self::struct_key(def);
    if let Some(&idx) = self.struct_keys.get(&key) {
      return idx;
    }
    let desc_id = self.alloc_desc_id();
    let fields: Vec<StructFieldLayout> = def
      .fields
      .iter()
      .enumerate()
      .map(|(i, tag)| {
        let field_ty = def.field_types.get(i).map(|t| t.as_ref());
        let val_type = field_ty.map(wasm_val_type).unwrap_or(ValType::I32);
        let ownership = field_ty.map(classify_ownership).unwrap_or(RcOwnershipClass::HeapManaged);
        StructFieldLayout {
          tag: tag.clone(),
          val_type,
          ownership,
        }
      })
      .collect();
    let total_bytes = (8 + (fields.len() as i32) * 8).max(MIN_ALLOC_BYTES);
    let kind_and_size = (total_bytes << 16) | (desc_id & 0xFFFF);
    let idx = self.structs.len();
    self.structs.push(StructLayout {
      desc_id,
      fields,
      total_bytes,
      kind_and_size,
    });
    self.struct_keys.insert(key, idx);
    idx
  }

  fn register_enum(&mut self, def: &CalcitEnumDef) -> usize {
    let key = Self::enum_key(def);
    if let Some(&idx) = self.enum_keys.get(&key) {
      return idx;
    }
    let desc_id = self.alloc_desc_id();
    let mut max_arity = 0usize;
    let variants: Vec<EnumVariantLayout> = def
      .variants()
      .iter()
      .map(|v| {
        max_arity = max_arity.max(v.payload_types.len());
        let payloads = v
          .payload_types
          .iter()
          .map(|pt| (wasm_val_type(pt.as_ref()), classify_ownership(pt.as_ref())))
          .collect();
        EnumVariantLayout {
          tag: v.tag.clone(),
          payloads,
        }
      })
      .collect();
    let total_bytes = (16 + (max_arity as i32) * 8).max(MIN_ALLOC_BYTES);
    let kind_and_size = (total_bytes << 16) | (desc_id & 0xFFFF);
    let idx = self.enums.len();
    self.enums.push(EnumLayout {
      desc_id,
      variants,
      total_bytes,
      kind_and_size,
    });
    self.enum_keys.insert(key, idx);
    idx
  }

  fn lookup_struct(&self, def: &CalcitStructDef) -> Option<&StructLayout> {
    let key = Self::struct_key(def);
    self.struct_keys.get(&key).map(|&idx| &self.structs[idx])
  }

  fn lookup_enum(&self, def: &CalcitEnumDef) -> Option<&EnumLayout> {
    let key = Self::enum_key(def);
    self.enum_keys.get(&key).map(|&idx| &self.enums[idx])
  }

  fn collect_program(&mut self, program: &PerceusProgram) {
    for module in program.modules.values() {
      for def in module.defs.values() {
        self.collect_type(def.schema.as_ref());
        match &def.kind {
          PerceusDefKind::StructDef(s) => {
            self.register_struct(s);
          }
          PerceusDefKind::EnumDef(e) => {
            self.register_enum(e);
          }
          PerceusDefKind::Function(f) => {
            for p in &f.params {
              self.collect_type(p.ty.as_ref());
            }
            self.collect_type(f.return_ty.as_ref());
            for expr in &f.body {
              self.collect_expr(expr);
            }
          }
          PerceusDefKind::Const(e) => self.collect_expr(e),
          PerceusDefKind::GlobalRef { init, value_ty } => {
            self.collect_type(value_ty.as_ref());
            self.collect_expr(init);
          }
          PerceusDefKind::TraitDef(_) => {}
          PerceusDefKind::ImplDef(impl_def) => {
            for (_, e) in &impl_def.methods {
              self.collect_expr(e);
            }
          }
        }
      }
    }
  }

  fn collect_type(&mut self, ty: &CalcitTypeAnnotation) {
    if let Some(s) = ty.resolve_to_struct() {
      self.register_struct(&s);
      for ft in s.field_types.iter() {
        self.collect_type(ft.as_ref());
      }
    }
    if let Some(e) = ty.resolve_to_enum() {
      self.register_enum(&e);
      for v in e.variants() {
        for pt in v.payload_types.iter() {
          self.collect_type(pt.as_ref());
        }
      }
    }
  }

  fn collect_expr(&mut self, expr: &PerceusExpr) {
    self.collect_type(expr.ty.as_ref());
    match &expr.kind {
      PerceusExprKind::Literal(TypedLiteral::Tag(tag)) => {
        self.intern_tag(tag);
      }
      PerceusExprKind::Literal(_)
      | PerceusExprKind::Local { .. }
      | PerceusExprKind::GlobalRef { .. }
      | PerceusExprKind::TypeValue(_)
      | PerceusExprKind::Opaque(_) => {}
      PerceusExprKind::Dup { ty, body, .. } | PerceusExprKind::Drop { ty, body, .. } | PerceusExprKind::DropReuse { ty, body, .. } => {
        self.collect_type(ty.as_ref());
        self.collect_expr(body);
      }
      PerceusExprKind::ReuseAlloc { layout, kind, .. } => {
        match layout {
          ReuseLayout::Struct { struct_def, ty } => {
            if let Some(s) = struct_def {
              self.register_struct(s);
            }
            self.collect_type(ty.as_ref());
          }
          ReuseLayout::Enum { enum_def, ty, .. } => {
            if let Some(e) = enum_def {
              self.register_enum(e);
            }
            self.collect_type(ty.as_ref());
          }
        }
        match kind {
          ReuseAllocKind::StructUpdate { updates } => {
            for u in updates {
              self.collect_expr(&u.value);
            }
          }
          ReuseAllocKind::StructConstruct { struct_def, fields } => {
            if let Some(s) = struct_def {
              self.register_struct(s);
            }
            for (_, v) in fields {
              self.collect_expr(v);
            }
          }
          ReuseAllocKind::EnumConstruct { enum_def, payloads, .. } => {
            if let Some(e) = enum_def {
              self.register_enum(e);
            }
            for p in payloads {
              self.collect_expr(p);
            }
          }
        }
      }
      PerceusExprKind::Let { binding, init, body } => {
        self.collect_type(binding.ty.as_ref());
        self.collect_expr(init);
        for e in body {
          self.collect_expr(e);
        }
      }
      PerceusExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        self.collect_expr(cond);
        self.collect_expr(then_branch);
        self.collect_expr(else_branch);
      }
      PerceusExprKind::Recur(args)
      | PerceusExprKind::Do(args)
      | PerceusExprKind::CallDirect { args, .. }
      | PerceusExprKind::CallProc { args, .. } => {
        for a in args {
          self.collect_expr(a);
        }
      }
      PerceusExprKind::StructConstruct { struct_def, fields } => {
        if let Some(s) = struct_def {
          self.register_struct(s);
        }
        for (_, v) in fields {
          self.collect_expr(v);
        }
      }
      PerceusExprKind::StructFieldGet { target, .. } => self.collect_expr(target),
      PerceusExprKind::StructFieldUpdate { target, updates } => {
        self.collect_expr(target);
        for u in updates {
          self.collect_expr(&u.value);
        }
      }
      PerceusExprKind::EnumConstruct { enum_def, payloads, .. } => {
        if let Some(e) = enum_def {
          self.register_enum(e);
        }
        for p in payloads {
          self.collect_expr(p);
        }
      }
      PerceusExprKind::Match { scrutinee, enum_def, arms } => {
        if let Some(e) = enum_def {
          self.register_enum(e);
        }
        self.collect_expr(scrutinee);
        for arm in arms {
          if let PerceusMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              self.collect_type(b.ty.as_ref());
            }
          }
          self.collect_expr(&arm.body);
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
/// recursively calls `$rc_drop` on all heap-managed child fields / enum payloads.
fn build_rt_rc_drop_children(registry: &TypeRegistry) -> Function {
  let needs_struct_drop = registry.structs.iter().any(StructLayout::has_heap_fields);
  let needs_enum_drop = registry.enums.iter().any(EnumLayout::has_heap_payloads);
  if !needs_struct_drop && !needs_enum_drop {
    let mut f = Function::new([]);
    f.instruction(&Instruction::End);
    return f;
  }

  // Param 0: ptr (i32)
  // Local 1: desc_id (i32)
  // Local 2: variant_idx (i32)
  let mut f = Function::new([(2, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(1));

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
    let mut param_types = Vec::with_capacity(perceus_fn.params.len());
    for (i, param) in perceus_fn.params.iter().enumerate() {
      param_types.push(wasm_val_type(param.ty.as_ref()));
      local_scopes.entry(param.local()).or_default().push(i as u32);
    }
    Self {
      owner,
      registry,
      user_fns,
      param_count: perceus_fn.params.len() as u32,
      param_types,
      extra_locals: Vec::new(),
      local_scopes,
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

  fn bind_local(&mut self, local: PerceusLocal, ty: ValType) -> u32 {
    let idx = self.alloc_local(ty);
    self.local_scopes.entry(local).or_default().push(idx);
    idx
  }

  fn unbind_local(&mut self, local: &PerceusLocal) {
    if let Some(stack) = self.local_scopes.get_mut(local) {
      stack.pop();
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
  ) -> Result<&'a StructLayout, PerceusCodegenError> {
    let def = struct_def
      .cloned()
      .or_else(|| ty.resolve_to_struct().map(Arc::new))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("cannot resolve nominal struct layout for type {ty:?}")))?;
    self
      .registry
      .lookup_struct(&def)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unregistered struct layout `{}`", def.name)))
  }

  fn resolve_enum_layout(
    &self,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    ty: &CalcitTypeAnnotation,
  ) -> Result<&'a EnumLayout, PerceusCodegenError> {
    let def = enum_def
      .cloned()
      .or_else(|| ty.resolve_to_enum().map(Arc::new))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("cannot resolve nominal enum layout for type {ty:?}")))?;
    self
      .registry
      .lookup_enum(&def)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unregistered enum layout `{}`", def.name())))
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
        TypedLiteral::Str(_) | TypedLiteral::Buffer(_) => Err(PerceusCodegenError::new(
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
        self.emit(Instruction::LocalGet(wasm_idx));
        self.emit(Instruction::Call(FN_RC_DUP));
        self.emit_expr(body)
      }

      PerceusExprKind::Drop { local, body, .. } => {
        let wasm_idx = self.lookup_local(local)?;
        self.emit(Instruction::LocalGet(wasm_idx));
        self.emit(Instruction::Call(FN_RC_DROP));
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
        self.emit_expr(init)?;
        let val_ty = wasm_val_type(binding.ty.as_ref());
        let local = binding.local();
        let wasm_idx = self.bind_local(local.clone(), val_ty);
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
        self.emit_expr(cond)?;
        let res_ty = wasm_val_type(expr.ty.as_ref());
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
          self.emit_core_scalar_call(callee_def.as_ref(), args)
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("direct call target `{callee_ns}/{callee_def}` not found in PerceusProgram"),
          ))
        }
      }

      PerceusExprKind::CallProc { proc, args } => self.emit_call_proc(*proc, args),

      PerceusExprKind::StructConstruct { struct_def, fields } => {
        let layout = self.resolve_struct_layout(struct_def.as_ref(), expr.ty.as_ref())?;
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
        let layout = self.resolve_struct_layout(None, target.ty.as_ref())?;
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
        let layout = self
          .resolve_struct_layout(None, target.ty.as_ref())
          .or_else(|_| self.resolve_struct_layout(None, expr.ty.as_ref()))?;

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
        let layout = self.resolve_enum_layout(enum_def.as_ref(), expr.ty.as_ref())?;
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
        let layout = self.resolve_enum_layout(enum_def.as_ref(), scrutinee.ty.as_ref())?;
        self.emit_expr(scrutinee)?;
        let scrut_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(scrut_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        let tag_local = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tag_local));

        let res_ty = wasm_val_type(expr.ty.as_ref());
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
                let (p_ty, _) = v_layout.payloads[j];
                let local_key = binding.local();
                let b_wasm = self.bind_local(local_key.clone(), p_ty);
                self.emit(Instruction::LocalGet(scrut_ptr));
                self.emit_load_slot(EnumLayout::payload_offset(j), p_ty);
                self.emit(Instruction::LocalSet(b_wasm));
                if binding.ownership.is_heap_managed() {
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
        let s_layout = self.resolve_struct_layout(struct_def, ty)?;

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
        let s_layout = self.resolve_struct_layout(struct_def.as_ref(), ty)?;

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
        let e_layout = self.resolve_enum_layout(enum_def.as_ref(), ty)?;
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

  fn emit_call_proc(&mut self, proc: CalcitProc, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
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
      CalcitProc::NativeEquals => {
        self.expect_arity("&=", args, 2)?;
        if args[0].ownership.is_heap_managed() || args[1].ownership.is_heap_managed() {
          return Err(PerceusCodegenError::new(
            self.owner,
            "structural `&=` on heap-managed values is not yet supported in the Perceus RC prototype backend",
          ));
        }
        let lhs_ty = wasm_val_type(args[0].ty.as_ref());
        let rhs_ty = wasm_val_type(args[1].ty.as_ref());
        if lhs_ty != rhs_ty {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&=` operand type mismatch: {lhs_ty:?} vs {rhs_ty:?}"),
          ));
        }
        self.emit_expr(&args[0])?;
        self.emit_expr(&args[1])?;
        match lhs_ty {
          ValType::F64 => self.emit(Instruction::F64Eq),
          ValType::I32 => self.emit(Instruction::I32Eq),
          _ => unreachable!(),
        }
        Ok(())
      }
      CalcitProc::Identical => {
        self.expect_arity("identical?", args, 2)?;
        let lhs_ty = wasm_val_type(args[0].ty.as_ref());
        let rhs_ty = wasm_val_type(args[1].ty.as_ref());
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

        if args[0].ownership.is_heap_managed() {
          self.emit(Instruction::LocalGet(a));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        if args[1].ownership.is_heap_managed() {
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

  fn emit_core_scalar_call(&mut self, name: &str, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    match name {
      "&<=" | "<=" => self.emit_f64_binop(args, Instruction::F64Le, name),
      "&>=" | ">=" => self.emit_f64_binop(args, Instruction::F64Ge, name),
      "&!=" | "!=" => {
        self.emit_call_proc(CalcitProc::NativeEquals, args)?;
        self.emit(Instruction::I32Eqz);
        Ok(())
      }
      "+" => self.emit_f64_binop(args, Instruction::F64Add, "+"),
      "-" => self.emit_call_proc(CalcitProc::NativeMinus, args),
      "*" => self.emit_f64_binop(args, Instruction::F64Mul, "*"),
      "/" => self.emit_f64_binop(args, Instruction::F64Div, "/"),
      "<" => self.emit_f64_binop(args, Instruction::F64Lt, "<"),
      ">" => self.emit_f64_binop(args, Instruction::F64Gt, ">"),
      "=" => self.emit_call_proc(CalcitProc::NativeEquals, args),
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
            &str:count |hello
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.unsup
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.unsup", &["main!"]);
    let err = emit_perceus_program_to_wasm(&perceus, &PerceusWasmOptions::default())
      .expect_err("expected structured error for unsupported string/proc");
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
}
