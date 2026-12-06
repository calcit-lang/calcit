//! Linear-memory Perceus RC WebAssembly codegen backend (#3234, #3264).
//!
//! Compiles a verified [`calcit_core::perceus_rc::PerceusProgram`] directly to a
//! standalone WebAssembly binary module (`.wasm`) using `wasm-encoder`, with:
//!
//! - Unboxed scalars (`f64` for `Number`/`Numeric`, `i32` for `Bool`/`Tag`/`Unit`/`Nil`).
//! - 8-byte aligned linear-memory heap objects with header `[rc: i32, kind_and_size: i32, payload...]`,
//!   covering UTF-8 `String`s, persistent/in-place `List<T>`, `Set<T>`, and `Map<K, V>` buffers,
//!   first-class lexical closures (`funcref` table + `call_indirect` trampolines with per-closure
//!   capture drop descriptors), and monomorphized nominal `Struct`/`Enum` values (`Option<T>`,
//!   `Result<T, E>`, and user-defined ADTs).
//! - Size-class segregated free-list + bump allocator (`$alloc`, `$free`).
//! - Exact Perceus reference counting (`$rc_dup`, `$rc_drop`, `$rc_drop_children`),
//!   in-place reuse (`$rc_drop_reuse`, `$alloc_reuse`, and `rc == 1` collection capacity reuse),
//!   higher-order `map`/`filter`/`reduce` (`foldl`) loops, and tail-loop `Recur` lowering.
//! - Exported allocation counters (`__perceus_live_allocs`, `__perceus_total_allocs`,
//!   `__perceus_reuse_hits`) for deterministic zero-leak and O(1) reuse verification.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use calcit_core::calcit::{
  CalcitEnumDef, CalcitFnTypeAnnotation, CalcitProc, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation, resolve_type_slot,
};
use calcit_core::perceus_rc::{
  PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusLocal, PerceusMatchPattern, PerceusParam, PerceusProgram,
  RcOwnershipClass, ReuseAllocKind, ReuseLayout, ReuseToken, classify_ownership as raw_classify_ownership, lower_perceus_program,
  verify_perceus_program,
};
use calcit_core::typed_ir::{TypedExportKind, TypedLiteral, TypedProgram};
use cirru_edn::EdnTag;
use wasm_encoder::{
  BlockType, CodeSection, ConstExpr, DataSection, ElementMode, ElementSection, ElementSegment, Elements, EntityType, ExportKind,
  ExportSection, Function, FunctionSection, GlobalSection, GlobalType, Ieee64, ImportSection, Instruction, MemArg, MemorySection,
  MemoryType, Module, RefType, TableSection, TableType, TypeSection, ValType,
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
  /// Optional entry function `(namespace, def_name)` to also export as `"main"`
  /// (and invoke from `"_start"` when `wasi` is enabled).
  pub entry: Option<(String, String)>,
  /// Initial linear memory size in 64 KiB pages (defaults to 16 pages = 1 MiB).
  pub initial_memory_pages: Option<u64>,
  /// Emit a WASI Preview 1 (`wasi_snapshot_preview1`) command module importing `fd_write`,
  /// exporting `"_start"`, and enabling `println` / `echo` / `eprintln`.
  pub wasi: bool,
}

/// Lower a verified [`TypedProgram`] through Perceus RC insertion and ownership
/// verification, then compile it into a standalone linear-memory WebAssembly module.
pub fn emit_perceus_wasm_module(program: &TypedProgram, options: &PerceusWasmOptions) -> Result<Vec<u8>, PerceusCodegenError> {
  let perceus = lower_perceus_program(program);
  if let Err(errors) = verify_perceus_program(&perceus) {
    let summary = errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
    return Err(PerceusCodegenError::new("perceus-verify", summary));
  }
  emit_perceus_program_to_wasm(&perceus, options)
}

fn intern_wasm_sig(
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
  params: Vec<ValType>,
  results: Vec<ValType>,
) -> u32 {
  let key = (params.clone(), results.clone());
  if let Some(&idx) = sig_cache.get(&key) {
    return idx;
  }
  let idx = type_sec.len();
  type_sec.ty().function(params, results);
  sig_cache.insert(key, idx);
  idx
}

thread_local! {
  static ACTIVE_MODULE_NAMESPACES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct ActiveModuleNamespacesGuard;

impl ActiveModuleNamespacesGuard {
  fn install(program: &PerceusProgram) -> Self {
    let namespaces: Vec<String> = program.modules.keys().map(ToString::to_string).collect();
    ACTIVE_MODULE_NAMESPACES.with(|slot| {
      *slot.borrow_mut() = namespaces;
    });
    Self
  }
}

impl Drop for ActiveModuleNamespacesGuard {
  fn drop(&mut self) {
    ACTIVE_MODULE_NAMESPACES.with(|slot| slot.borrow_mut().clear());
  }
}

/// Compile a verified [`PerceusProgram`] into a valid WebAssembly binary module.
pub fn emit_perceus_program_to_wasm(program: &PerceusProgram, options: &PerceusWasmOptions) -> Result<Vec<u8>, PerceusCodegenError> {
  let _ns_guard = ActiveModuleNamespacesGuard::install(program);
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
  let mut import_sec = ImportSection::new();
  let mut func_sec = FunctionSection::new();
  let mut code_sec = CodeSection::new();
  let mut export_sec = ExportSection::new();
  let mut sig_cache: HashMap<(Vec<ValType>, Vec<ValType>), u32> = HashMap::new();

  let import_offset: u32 = if options.wasi {
    let fd_write_sig = intern_wasm_sig(
      &mut type_sec,
      &mut sig_cache,
      vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
      vec![ValType::I32],
    );
    import_sec.import("wasi_snapshot_preview1", "fd_write", EntityType::Function(fd_write_sig));
    1
  } else {
    0
  };

  // Runtime function indices (fixed 0-based slots 0..25, shifted by `import_offset` in WASM):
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
  // 17: $map_prepare_insert(m: i32, desc_id: i32, count_reuse: i32) -> i32
  // 18: $map_prepare_overwrite(m: i32, idx: i32, desc_id: i32, count_reuse: i32) -> i32
  // 19: $map_remove_at(m: i32, idx: i32, desc_id: i32) -> i32
  // 20: $set_remove_at(s: i32, idx: i32, desc_id: i32) -> i32
  // 21: $str_char_to_byte(s: i32, char_idx: i32) -> i32
  // 22: $f64_to_str(val: f64) -> i32
  // 23: $pow_f64(base: f64, exp: f64) -> f64
  // 24: $wasi_write_all(fd: i32, ptr: i32, len: i32)
  // 25: $any_eq_borrow(a: i32, b: i32) -> i32
  let rt_sigs = [
    (vec![ValType::I32], vec![ValType::I32]),                                           // $alloc
    (vec![ValType::I32], vec![]),                                                       // $free
    (vec![ValType::I32], vec![]),                                                       // $rc_dup
    (vec![ValType::I32], vec![]),                                                       // $rc_drop_children
    (vec![ValType::I32], vec![]),                                                       // $rc_drop
    (vec![ValType::I32], vec![ValType::I32]),                                           // $rc_drop_reuse
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // $alloc_reuse
    (vec![], vec![ValType::I32]),                                                       // $__perceus_live_allocs
    (vec![], vec![ValType::I32]),                                                       // $__perceus_total_allocs
    (vec![], vec![ValType::I32]),                                                       // $__perceus_reuse_hits
    (vec![], vec![ValType::I32]),                                                       // $__perceus_heap_ptr
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // $str_from_rodata
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // $str_concat
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // $str_eq_borrow
    (vec![ValType::I32], vec![ValType::F64]),                                           // $str_char_count
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // $list_prepare_append
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // $list_prepare_prepend
    (vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]),               // $map_prepare_insert
    (vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]), // $map_prepare_overwrite
    (vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]),               // $map_remove_at
    (vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]),               // $set_remove_at
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // $str_char_to_byte
    (vec![ValType::F64], vec![ValType::I32]),                                           // $f64_to_str
    (vec![ValType::F64, ValType::F64], vec![ValType::F64]),                             // $pow_f64
    (vec![ValType::I32, ValType::I32, ValType::I32], vec![]),                           // $wasi_write_all
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // $any_eq_borrow
  ];
  for (params, results) in rt_sigs {
    let sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, params, results);
    func_sec.function(sig_idx);
  }

  let user_fn_base = import_offset + RUNTIME_FN_COUNT;
  let mut user_fn_map: HashMap<(String, String), UserFnInfo> = HashMap::new();
  for (offset, (ns, def_name, perceus_fn)) in fn_entries.iter().enumerate() {
    let func_idx = user_fn_base + offset as u32;
    let param_types: Vec<ValType> = perceus_fn.params.iter().map(|p| wasm_val_type(p.ty.as_ref())).collect();
    let ret_type = wasm_val_type(perceus_fn.return_ty.as_ref());
    let sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, param_types.clone(), vec![ret_type]);
    func_sec.function(sig_idx);
    user_fn_map.insert(
      (ns.clone(), def_name.clone()),
      UserFnInfo {
        func_idx,
        param_types,
        ret_type,
      },
    );
  }

  let impl_fn_base = user_fn_base + (fn_entries.len() as u32);
  let mut impl_fn_infos: Vec<UserFnInfo> = Vec::with_capacity(registry.impl_method_fns.len());
  for (offset, impl_entry) in registry.impl_method_fns.iter().enumerate() {
    if impl_entry.func.rest_param.is_some() {
      return Err(PerceusCodegenError::new(
        &impl_entry.owner,
        "variadic rest parameters on trait impl methods are not yet supported by the Perceus RC backend",
      ));
    }
    let func_idx = impl_fn_base + (offset as u32);
    let sig_idx = intern_wasm_sig(
      &mut type_sec,
      &mut sig_cache,
      impl_entry.param_types.clone(),
      vec![impl_entry.ret_type],
    );
    func_sec.function(sig_idx);
    impl_fn_infos.push(UserFnInfo {
      func_idx,
      param_types: impl_entry.param_types.clone(),
      ret_type: impl_entry.ret_type,
    });
  }

  let lambda_func_base = impl_fn_base + (registry.impl_method_fns.len() as u32);
  let mut elem_funcs: Vec<u32> = vec![0; registry.next_table_idx as usize];
  for (offset, lambda_entry) in registry.lambdas.iter().enumerate() {
    if lambda_entry.func.rest_param.is_some() {
      return Err(PerceusCodegenError::new(
        &lambda_entry.owner,
        "variadic rest parameters on closures are not yet supported by the Perceus RC prototype backend",
      ));
    }
    let wasm_func_idx = lambda_func_base + (offset as u32);
    let mut params = Vec::with_capacity(1 + lambda_entry.func.params.len());
    params.push(ValType::I32); // env_ptr
    for p in &lambda_entry.func.params {
      params.push(wasm_val_type(p.ty.as_ref()));
    }
    let ret_ty = wasm_val_type(lambda_entry.ret_eff_ty.as_ref());
    let sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, params, vec![ret_ty]);
    func_sec.function(sig_idx);
    elem_funcs[lambda_entry.table_idx as usize] = wasm_func_idx;
  }

  let wrapper_func_base = lambda_func_base + (registry.lambdas.len() as u32);
  for (offset, wrapper) in registry.global_fn_wrappers.iter().enumerate() {
    let info = user_fn_map
      .get(&(wrapper.target_ns.clone(), wrapper.target_def.clone()))
      .ok_or_else(|| {
        PerceusCodegenError::new(
          format!("{}/{}", wrapper.target_ns, wrapper.target_def),
          "missing target function for closure wrapper trampoline",
        )
      })?;
    let wasm_func_idx = wrapper_func_base + (offset as u32);
    let mut params = Vec::with_capacity(1 + info.param_types.len());
    params.push(ValType::I32); // env_ptr
    params.extend_from_slice(&info.param_types);
    let sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, params, vec![info.ret_type]);
    func_sec.function(sig_idx);
    elem_funcs[wrapper.table_idx as usize] = wasm_func_idx;
  }

  let trampoline_func_base = wrapper_func_base + (registry.global_fn_wrappers.len() as u32);
  for (offset, tramp) in registry.dyn_trampolines.iter().enumerate() {
    if tramp.method_sig.rest_type.is_some() {
      return Err(PerceusCodegenError::new(
        format!("{}::{}", tramp.trait_key, tramp.method_name),
        "variadic trait methods are not object-safe in Perceus RC WASM",
      ));
    }
    let wasm_func_idx = trampoline_func_base + (offset as u32);
    let mut params = Vec::with_capacity(tramp.method_sig.arg_types.len().max(1));
    params.push(ValType::I32); // dyn_ptr
    for arg_ty in tramp.method_sig.arg_types.iter().skip(1) {
      params.push(wasm_val_type(arg_ty.as_ref()));
    }
    let ret_ty = wasm_val_type(tramp.method_sig.return_type.as_ref());
    let sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, params, vec![ret_ty]);
    func_sec.function(sig_idx);
    elem_funcs[tramp.table_idx as usize] = wasm_func_idx;
  }

  let wasi_start_info: Option<(u32, u32, bool)> = if options.wasi {
    let (entry_ns, entry_def) = options.entry.as_ref().ok_or_else(|| {
      PerceusCodegenError::new(
        "_start",
        "WASI Perceus command target requires an `entry` function (`(namespace, def_name)`)",
      )
    })?;
    let info = user_fn_map
      .get(&(entry_ns.clone(), entry_def.clone()))
      .ok_or_else(|| PerceusCodegenError::new(format!("{entry_ns}/{entry_def}"), "WASI entry function not found in PerceusProgram"))?;
    if !info.param_types.is_empty() {
      return Err(PerceusCodegenError::new(
        format!("{entry_ns}/{entry_def}"),
        format!(
          "WASI command entry `{entry_ns}/{entry_def}` must take 0 arguments, got {}",
          info.param_types.len()
        ),
      ));
    }
    let entry_ret_is_heap = fn_entries
      .iter()
      .find(|(n, d, _)| n == entry_ns && d == entry_def)
      .is_some_and(|(_, _, pf)| classify_ownership(pf.return_ty.as_ref()).is_heap_managed());
    let start_func_idx = trampoline_func_base + (registry.dyn_trampolines.len() as u32);
    let start_sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![], vec![]);
    func_sec.function(start_sig_idx);
    Some((start_func_idx, info.func_idx, entry_ret_is_heap))
  } else {
    None
  };

  let compile_env = CompileEnv {
    registry: &registry,
    user_fns: &user_fn_map,
    impl_fns: &impl_fn_infos,
    import_offset,
    wasi: options.wasi,
  };

  // Emit runtime function bodies (0..25).
  emit_rt_fn(&mut code_sec, build_rt_alloc(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_free(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_rc_dup(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_rc_drop_children(&registry), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_rc_drop(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_rc_drop_reuse(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_alloc_reuse(), import_offset);
  code_sec.function(&build_rt_getter(GLOBAL_LIVE_ALLOCS));
  code_sec.function(&build_rt_getter(GLOBAL_TOTAL_ALLOCS));
  code_sec.function(&build_rt_getter(GLOBAL_REUSE_HITS));
  code_sec.function(&build_rt_getter(GLOBAL_HEAP_PTR));
  emit_rt_fn(&mut code_sec, build_rt_str_from_rodata(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_str_concat(), import_offset);
  code_sec.function(&build_rt_str_eq_borrow());
  emit_rt_fn(&mut code_sec, build_rt_str_char_count(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_list_prepare_push(false), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_list_prepare_push(true), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_map_prepare_insert(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_map_prepare_overwrite(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_map_remove_at(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_set_remove_at(), import_offset);
  code_sec.function(&build_rt_str_char_to_byte());
  emit_rt_fn(&mut code_sec, build_rt_f64_to_str(), import_offset);
  code_sec.function(&build_rt_pow_f64());
  code_sec.function(&build_rt_wasi_write_all(options.wasi));
  let any_eq_fn = build_rt_any_eq_borrow(&compile_env, &mut type_sec, &mut sig_cache)?;
  code_sec.function(&any_eq_fn);

  // Emit user function bodies.
  for (ns, def_name, perceus_fn) in &fn_entries {
    let owner = format!("{ns}/{def_name}");
    let wasm_fn = compile_perceus_fn(&owner, perceus_fn, &compile_env, &mut type_sec, &mut sig_cache)?;
    code_sec.function(&wasm_fn);
  }

  // Emit trait impl method bodies.
  for impl_entry in &registry.impl_method_fns {
    let wasm_fn = compile_perceus_fn(&impl_entry.owner, &impl_entry.func, &compile_env, &mut type_sec, &mut sig_cache)?;
    code_sec.function(&wasm_fn);
  }

  // Emit closure trampoline + body functions.
  for lambda_entry in &registry.lambdas {
    let wasm_fn = compile_lambda_fn(lambda_entry, &compile_env, &mut type_sec, &mut sig_cache)?;
    code_sec.function(&wasm_fn);
  }

  // Emit top-level function value wrapper trampolines.
  for wrapper in &registry.global_fn_wrappers {
    let info = &user_fn_map[&(wrapper.target_ns.clone(), wrapper.target_def.clone())];
    emit_rt_fn(&mut code_sec, build_global_fn_wrapper(info), import_offset);
  }

  // Emit `dyn Trait` vtable dispatch trampolines.
  for tramp in &registry.dyn_trampolines {
    let wasm_fn = build_dyn_vtable_trampoline(tramp, &compile_env)?;
    code_sec.function(&wasm_fn);
  }

  if let Some((_, entry_func_idx, entry_ret_is_heap)) = wasi_start_info {
    let mut start_fn = Function::new([]);
    start_fn.instruction(&Instruction::Call(entry_func_idx));
    if entry_ret_is_heap {
      start_fn.instruction(&Instruction::Call(import_offset + FN_RC_DROP));
    } else {
      start_fn.instruction(&Instruction::Drop);
    }
    start_fn.instruction(&Instruction::End);
    code_sec.function(&start_fn);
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

  // Global section: $heap_ptr, $live_allocs, $total_allocs, $reuse_hits, $large_free_finger.
  let mut global_sec = GlobalSection::new();
  global_sec.global(
    GlobalType {
      val_type: ValType::I32,
      mutable: true,
      shared: false,
    },
    &ConstExpr::i32_const(heap_start),
  );
  for _ in 0..4 {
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
    ("__perceus_live_allocs", import_offset + FN_LIVE_ALLOCS),
    ("__perceus_total_allocs", import_offset + FN_TOTAL_ALLOCS),
    ("__perceus_reuse_hits", import_offset + FN_REUSE_HITS),
    ("__perceus_heap_ptr", import_offset + FN_HEAP_PTR),
    ("__perceus_rc_drop", import_offset + FN_RC_DROP),
  ];
  for (name, idx) in rt_exports {
    export_sec.export(name, ExportKind::Func, idx);
    exported_names.insert(name.to_owned());
  }

  if let Some((start_func_idx, _, _)) = wasi_start_info
    && exported_names.insert("_start".to_owned())
  {
    export_sec.export("_start", ExportKind::Func, start_func_idx);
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

  // Assemble the WebAssembly module (sections strictly in WASM binary spec order).
  let mut module = Module::new();
  module.section(&type_sec);
  if options.wasi {
    module.section(&import_sec);
  }
  module.section(&func_sec);
  if !elem_funcs.is_empty() {
    let mut table_sec = TableSection::new();
    table_sec.table(TableType {
      element_type: RefType::FUNCREF,
      table64: false,
      minimum: elem_funcs.len() as u64,
      maximum: Some(elem_funcs.len() as u64),
      shared: false,
    });
    module.section(&table_sec);
  }
  module.section(&mem_sec);
  module.section(&global_sec);
  module.section(&export_sec);
  if !elem_funcs.is_empty() {
    let mut elem_sec = ElementSection::new();
    let zero_offset = ConstExpr::i32_const(0);
    elem_sec.segment(ElementSegment {
      mode: ElementMode::Active {
        table: None,
        offset: &zero_offset,
      },
      elements: Elements::Functions(Cow::Borrowed(&elem_funcs)),
    });
    module.section(&elem_sec);
  }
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
/// 8-byte size classes up to 1016 bytes). Address-ordered coalescing large-block
/// (`>= 1024` bytes) free-list head lives at `640`. Heap bump allocation starts at 1024.
const FREE_LIST_TABLE_BASE: i32 = 64;
const FREE_LIST_BUCKETS: i32 = 128;
const FREE_LIST_MAX_BYTES: i32 = FREE_LIST_BUCKETS * 8;
const LARGE_BLOCK_SIZE_TAG: i32 = 0xFFFF;
const LARGE_BLOCK_KIND_ONLY: i32 = LARGE_BLOCK_SIZE_TAG << 16;
const LARGE_BLOCK_PREFIX_BYTES: i32 = 8;
const LARGE_BLOCK_MIN_SPLIT_REM: i32 = FREE_LIST_MAX_BYTES + LARGE_BLOCK_PREFIX_BYTES;
const LARGE_FREE_LIST_HEAD: i32 = 640;
const HEAP_BASE: i32 = 1024;
const MIN_ALLOC_BYTES: i32 = 16;

fn compute_header_size_tag(total_bytes: i32) -> i32 {
  if total_bytes < FREE_LIST_MAX_BYTES {
    total_bytes
  } else {
    LARGE_BLOCK_SIZE_TAG
  }
}

/// Built-in heap object descriptor IDs stored in `header_word1 & 0xFFFF`.
const DESC_STRING: i32 = 1;
const DESC_LIST_SCALAR: i32 = 2;
const DESC_LIST_HEAP: i32 = 3;
const DESC_SET_SCALAR: i32 = 4;
const DESC_SET_HEAP: i32 = 5;
const DESC_MAP_SS: i32 = 6;
const DESC_MAP_SH: i32 = 7;
const DESC_MAP_HS: i32 = 8;
const DESC_MAP_HH: i32 = 9;
const DESC_CLOSURE_SCALAR: i32 = 10;
const DESC_ANY: i32 = 11;
const DESC_DYN_TRAIT: i32 = 12;
const FIRST_NOMINAL_DESC_ID: i32 = 16;

const BOXED_EXISTENTIAL_BYTES: i32 = 24;
const ANY_KIND_AND_SIZE: i32 = (BOXED_EXISTENTIAL_BYTES << 16) | DESC_ANY;
const DYN_TRAIT_KIND_AND_SIZE: i32 = (BOXED_EXISTENTIAL_BYTES << 16) | DESC_DYN_TRAIT;
const F64_FMT_SCRATCH_BASE: i32 = 576;
const F64_FMT_SCRATCH_END: i32 = 640;

fn map_desc_id(key_heap: bool, val_heap: bool) -> i32 {
  match (key_heap, val_heap) {
    (false, false) => DESC_MAP_SS,
    (false, true) => DESC_MAP_SH,
    (true, false) => DESC_MAP_HS,
    (true, true) => DESC_MAP_HH,
  }
}

const GLOBAL_HEAP_PTR: u32 = 0;
const GLOBAL_LIVE_ALLOCS: u32 = 1;
const GLOBAL_TOTAL_ALLOCS: u32 = 2;
const GLOBAL_REUSE_HITS: u32 = 3;
const GLOBAL_LARGE_FREE_FINGER: u32 = 4;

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
const FN_MAP_PREPARE_INSERT: u32 = 17;
const FN_MAP_PREPARE_OVERWRITE: u32 = 18;
const FN_MAP_REMOVE_AT: u32 = 19;
const FN_SET_REMOVE_AT: u32 = 20;
const FN_STR_CHAR_TO_BYTE: u32 = 21;
const FN_F64_TO_STR: u32 = 22;
const FN_POW_F64: u32 = 23;
const FN_WASI_WRITE_ALL: u32 = 24;
const FN_ANY_EQ_BORROW: u32 = 25;
const RUNTIME_FN_COUNT: u32 = 26;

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

fn unwrap_schema_alias(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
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

fn qualify_unqualified_type_refs(ty: &Arc<CalcitTypeAnnotation>, ns: &str, generics: &[Arc<str>]) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let mapped_args: Vec<Arc<CalcitTypeAnnotation>> = args.iter().map(|a| qualify_unqualified_type_refs(a, ns, generics)).collect();
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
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

fn wasm_val_type(ty: &CalcitTypeAnnotation) -> ValType {
  match ty {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => ValType::F64,
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty)
      .map(|expanded| wasm_val_type(expanded.as_ref()))
      .unwrap_or(ValType::I32),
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
  ret_type: ValType,
}

#[derive(Clone, Debug)]
struct ClosureLayout {
  desc_id: i32,
  captures: Vec<(ValType, RcOwnershipClass)>,
  total_bytes: i32,
  kind_and_size: i32,
}

impl ClosureLayout {
  fn has_heap_captures(&self) -> bool {
    self.captures.iter().any(|(_, own)| own.is_heap_managed())
  }

  fn capture_offset(index: usize) -> u64 {
    16 + (index as u64) * 8
  }
}

#[derive(Clone, Debug)]
struct LambdaEntry {
  owner: String,
  func: PerceusFn,
  captures: Vec<(PerceusParam, ValType, Arc<CalcitTypeAnnotation>)>,
  ret_eff_ty: Arc<CalcitTypeAnnotation>,
  closure_layout_idx: usize,
  table_idx: u32,
}

#[derive(Clone, Debug)]
struct GlobalFnWrapper {
  target_ns: String,
  target_def: String,
  table_idx: u32,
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
  fn from_def(def: &CalcitStructDef, fallback_ns: Option<&str>) -> Self {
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
  fn from_def(def: &CalcitEnumDef, fallback_ns: Option<&str>) -> Self {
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
    let base_key = if matches!(raw_base, "Option" | "calcit.core/Option") && variant_names == ["some", "none"] {
      "calcit.core/Option".to_owned()
    } else if matches!(raw_base, "Result" | "calcit.core/Result") && variant_names == ["ok", "err"] {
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

fn extract_list_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::List(elem) => Some(elem.clone()),
    CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned(),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_list_elem_type(r.as_ref())),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref()).and_then(|r| extract_list_elem_type(r.as_ref())),
    _ => None,
  }
}

fn extract_set_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::Set(elem) => Some(elem.clone()),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_set_elem_type(r.as_ref())),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref()).and_then(|r| extract_set_elem_type(r.as_ref())),
    _ => None,
  }
}

fn extract_map_kv_types(ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  match ty {
    CalcitTypeAnnotation::Map(k, v) => Some((k.clone(), v.clone())),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_map_kv_types(r.as_ref())),
    CalcitTypeAnnotation::TypeSlot(slot) => resolve_type_slot(slot.as_ref()).and_then(|r| extract_map_kv_types(r.as_ref())),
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
  let lhs_exp = unwrap_schema_alias(lhs.as_ref()).unwrap_or_else(|| lhs.clone());
  let rhs_exp = unwrap_schema_alias(rhs.as_ref()).unwrap_or_else(|| rhs.clone());
  let lhs = &lhs_exp;
  let rhs = &rhs_exp;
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
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| contains_incomplete_type_slot(a.as_ref())) || contains_incomplete_type_slot(sig.return_type.as_ref())
    }
    _ => false,
  }
}

type LocalEffTypeMap = HashMap<PerceusLocal, Vec<Arc<CalcitTypeAnnotation>>>;

fn classify_ownership(ty: &CalcitTypeAnnotation) -> RcOwnershipClass {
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

fn effective_ownership(raw: RcOwnershipClass, eff_ty: &CalcitTypeAnnotation) -> RcOwnershipClass {
  let eff_own = classify_ownership(eff_ty);
  if eff_own.is_scalar() && !matches!(eff_ty, CalcitTypeAnnotation::Never) {
    RcOwnershipClass::UnboxedScalar
  } else if raw.is_heap_managed() {
    RcOwnershipClass::HeapManaged
  } else {
    eff_own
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
    PerceusExprKind::CallDynamic { callee, .. } => resolve_effective_expr_type(callee, local_types)
      .resolve_to_fn()
      .map(|sig| sig.return_type.clone())
      .unwrap_or_else(|| expr.ty.clone()),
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
      "nth" | "first" | "last" => {
        if let Some(recv) = args.first() {
          let recv_eff = resolve_effective_expr_type(recv, local_types);
          if let Some(et) = extract_list_elem_type(recv_eff.as_ref()) {
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![et])))
          } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) && callee_def.as_ref() != "last" {
            Arc::new(CalcitTypeAnnotation::TypeRef(
              Arc::from("calcit.core/Option"),
              Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
            ))
          } else {
            expr.ty.clone()
          }
        } else {
          expr.ty.clone()
        }
      }
      "get" => {
        if let Some(recv) = args.first() {
          let recv_eff = resolve_effective_expr_type(recv, local_types);
          if let Some((_, vt)) = extract_map_kv_types(recv_eff.as_ref()) {
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![vt])))
          } else if let Some(et) = extract_list_elem_type(recv_eff.as_ref()) {
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![et])))
          } else {
            expr.ty.clone()
          }
        } else {
          expr.ty.clone()
        }
      }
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
      "assoc" => {
        if let Some(recv) = args.first() {
          let recv_eff = resolve_effective_expr_type(recv, local_types);
          if let Some((mut k_acc, mut v_acc)) = extract_map_kv_types(recv_eff.as_ref()) {
            for pair in args[1..].as_chunks::<2>().0 {
              k_acc = merge_type_evidence(&k_acc, &resolve_effective_expr_type(&pair[0], local_types));
              v_acc = merge_type_evidence(&v_acc, &resolve_effective_expr_type(&pair[1], local_types));
            }
            Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
          } else if let Some(xs_elem) = extract_list_elem_type(recv_eff.as_ref()) {
            let val_eff = args
              .get(2)
              .map(|v| resolve_effective_expr_type(v, local_types))
              .unwrap_or_else(|| xs_elem.clone());
            Arc::new(CalcitTypeAnnotation::List(merge_type_evidence(&xs_elem, &val_eff)))
          } else {
            recv_eff
          }
        } else {
          expr.ty.clone()
        }
      }
      "dissoc" | "filter" | "&list:filter" | "reverse" | "rest" | "slice" => args
        .first()
        .map(|r| resolve_effective_expr_type(r, local_types))
        .unwrap_or_else(|| expr.ty.clone()),
      "concat" => {
        if let Some(first) = args.first() {
          let first_eff = resolve_effective_expr_type(first, local_types);
          if matches!(first_eff.as_ref(), CalcitTypeAnnotation::String) {
            Arc::new(CalcitTypeAnnotation::String)
          } else if extract_list_elem_type(first_eff.as_ref()).is_some() {
            let mut elem_acc = Arc::new(CalcitTypeAnnotation::Never);
            for a in args {
              if let Some(et) = extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()) {
                elem_acc = merge_type_evidence(&elem_acc, &et);
              }
            }
            Arc::new(CalcitTypeAnnotation::List(elem_acc))
          } else {
            expr.ty.clone()
          }
        } else {
          Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Never)))
        }
      }
      "union" | "difference" | "intersection" => {
        let mut elem_acc = Arc::new(CalcitTypeAnnotation::Never);
        for a in args {
          if let Some(et) = extract_set_elem_type(resolve_effective_expr_type(a, local_types).as_ref()) {
            elem_acc = merge_type_evidence(&elem_acc, &et);
          }
        }
        Arc::new(CalcitTypeAnnotation::Set(elem_acc))
      }
      "merge" => {
        let mut k_acc = Arc::new(CalcitTypeAnnotation::Never);
        let mut v_acc = Arc::new(CalcitTypeAnnotation::Never);
        for a in args {
          if let Some((kt, vt)) = extract_map_kv_types(resolve_effective_expr_type(a, local_types).as_ref()) {
            k_acc = merge_type_evidence(&k_acc, &kt);
            v_acc = merge_type_evidence(&v_acc, &vt);
          }
        }
        Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
      }
      "str" | "to-string" | "subs" | "trim" | "replace" => Arc::new(CalcitTypeAnnotation::String),
      "println" | "echo" | "eprintln" => Arc::new(CalcitTypeAnnotation::Unit),
      "integer?" | "starts-with?" | "ends-with?" => Arc::new(CalcitTypeAnnotation::Bool),
      "pow" => Arc::new(CalcitTypeAnnotation::Number),
      "include" | "exclude" => {
        if let Some(recv) = args.first() {
          let recv_eff = resolve_effective_expr_type(recv, local_types);
          if let Some(mut elem_acc) = extract_set_elem_type(recv_eff.as_ref()) {
            for item in &args[1..] {
              elem_acc = merge_type_evidence(&elem_acc, &resolve_effective_expr_type(item, local_types));
            }
            Arc::new(CalcitTypeAnnotation::Set(elem_acc))
          } else {
            recv_eff
          }
        } else {
          expr.ty.clone()
        }
      }
      "map" | "&list:map" => args
        .get(1)
        .and_then(|cb| resolve_effective_expr_type(cb, local_types).resolve_to_fn())
        .map(|sig| Arc::new(CalcitTypeAnnotation::List(sig.return_type.clone())))
        .unwrap_or_else(|| expr.ty.clone()),
      "reduce" | "foldl" => {
        let init_ty = args.get(1).map(|init| resolve_effective_expr_type(init, local_types));
        let cb_ret = args
          .get(2)
          .and_then(|cb| resolve_effective_expr_type(cb, local_types).resolve_to_fn())
          .map(|sig| sig.return_type.clone());
        match (init_ty, cb_ret) {
          (Some(a), Some(b)) => merge_type_evidence(&a, &b),
          (Some(a), None) => a,
          (None, Some(b)) => b,
          (None, None) => expr.ty.clone(),
        }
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
        "get" => {
          if let Some((_, vt)) = extract_map_kv_types(recv_eff.as_ref()) {
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![vt])))
          } else if let Some(et) = extract_list_elem_type(recv_eff.as_ref()) {
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![et])))
          } else {
            expr.ty.clone()
          }
        }
        "first" | "last" => extract_list_elem_type(recv_eff.as_ref())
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
        "assoc" => {
          if let Some((mut k_acc, mut v_acc)) = extract_map_kv_types(recv_eff.as_ref()) {
            for pair in args.as_chunks::<2>().0 {
              k_acc = merge_type_evidence(&k_acc, &resolve_effective_expr_type(&pair[0], local_types));
              v_acc = merge_type_evidence(&v_acc, &resolve_effective_expr_type(&pair[1], local_types));
            }
            Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
          } else {
            recv_eff
          }
        }
        "dissoc" | "filter" | "reverse" | "rest" | "slice" => recv_eff,
        "to-string" | "subs" | "trim" | "replace" => Arc::new(CalcitTypeAnnotation::String),
        "include" | "exclude" => {
          if let Some(mut elem_acc) = extract_set_elem_type(recv_eff.as_ref()) {
            for item in args {
              elem_acc = merge_type_evidence(&elem_acc, &resolve_effective_expr_type(item, local_types));
            }
            Arc::new(CalcitTypeAnnotation::Set(elem_acc))
          } else {
            recv_eff
          }
        }
        "map" => args
          .first()
          .and_then(|cb| resolve_effective_expr_type(cb, local_types).resolve_to_fn())
          .map(|sig| Arc::new(CalcitTypeAnnotation::List(sig.return_type.clone())))
          .unwrap_or_else(|| expr.ty.clone()),
        "foldl" | "reduce" => {
          let init_ty = args.first().map(|init| resolve_effective_expr_type(init, local_types));
          let cb_ret = args
            .get(1)
            .and_then(|cb| resolve_effective_expr_type(cb, local_types).resolve_to_fn())
            .map(|sig| sig.return_type.clone());
          match (init_ty, cb_ret) {
            (Some(a), Some(b)) => merge_type_evidence(&a, &b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => expr.ty.clone(),
          }
        }
        "call" => recv_eff
          .resolve_to_fn()
          .map(|sig| sig.return_type.clone())
          .unwrap_or_else(|| expr.ty.clone()),
        _ => {
          let clean = method.trim_start_matches('.').trim_start_matches(':');
          if let CalcitTypeAnnotation::DynTrait(trait_def) = recv_eff.as_ref()
            && let Some(sig) = find_trait_method_sig_raw(trait_def, clean)
          {
            sig.return_type.clone()
          } else if args.is_empty()
            && let Some((_, vt)) = extract_map_kv_types(recv_eff.as_ref())
          {
            Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![vt])))
          } else {
            expr.ty.clone()
          }
        }
      }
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
    PerceusExprKind::AnyBox { .. } => Arc::new(CalcitTypeAnnotation::Any),
    PerceusExprKind::AnyDowncast { target_ty, .. } => {
      let norm = unwrap_schema_alias(target_ty.as_ref()).unwrap_or_else(|| target_ty.clone());
      Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![norm])))
    }
    PerceusExprKind::DynBox { trait_def, .. } => Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone())),
    PerceusExprKind::CallProc { proc, args } => match proc {
      CalcitProc::List => {
        let mut elem_acc = Arc::new(CalcitTypeAnnotation::Never);
        for a in args {
          let a_ty = resolve_effective_expr_type(a, local_types);
          elem_acc = merge_type_evidence(&elem_acc, &a_ty);
        }
        Arc::new(CalcitTypeAnnotation::List(elem_acc))
      }
      CalcitProc::Set => {
        let mut elem_acc = Arc::new(CalcitTypeAnnotation::Never);
        for a in args {
          let a_ty = resolve_effective_expr_type(a, local_types);
          elem_acc = merge_type_evidence(&elem_acc, &a_ty);
        }
        Arc::new(CalcitTypeAnnotation::Set(elem_acc))
      }
      CalcitProc::NativeMap => {
        let mut k_acc = Arc::new(CalcitTypeAnnotation::Never);
        let mut v_acc = Arc::new(CalcitTypeAnnotation::Never);
        for pair in args.as_chunks::<2>().0 {
          k_acc = merge_type_evidence(&k_acc, &resolve_effective_expr_type(&pair[0], local_types));
          v_acc = merge_type_evidence(&v_acc, &resolve_effective_expr_type(&pair[1], local_types));
        }
        Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
      }
      CalcitProc::NativeMapGet => args
        .first()
        .and_then(|m| extract_map_kv_types(resolve_effective_expr_type(m, local_types).as_ref()))
        .map(|(_, vt)| Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![vt]))))
        .unwrap_or_else(|| expr.ty.clone()),
      CalcitProc::NativeMapAssoc => {
        if let Some(recv) = args.first() {
          let recv_eff = resolve_effective_expr_type(recv, local_types);
          if let Some((mut k_acc, mut v_acc)) = extract_map_kv_types(recv_eff.as_ref()) {
            for pair in args[1..].as_chunks::<2>().0 {
              k_acc = merge_type_evidence(&k_acc, &resolve_effective_expr_type(&pair[0], local_types));
              v_acc = merge_type_evidence(&v_acc, &resolve_effective_expr_type(&pair[1], local_types));
            }
            Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
          } else {
            recv_eff
          }
        } else {
          expr.ty.clone()
        }
      }
      CalcitProc::NativeMapDissoc => args
        .first()
        .map(|m| resolve_effective_expr_type(m, local_types))
        .unwrap_or_else(|| expr.ty.clone()),
      CalcitProc::NativeInclude | CalcitProc::NativeExclude => {
        if let Some(recv) = args.first() {
          let recv_eff = resolve_effective_expr_type(recv, local_types);
          if let Some(mut elem_acc) = extract_set_elem_type(recv_eff.as_ref()) {
            for item in &args[1..] {
              elem_acc = merge_type_evidence(&elem_acc, &resolve_effective_expr_type(item, local_types));
            }
            Arc::new(CalcitTypeAnnotation::Set(elem_acc))
          } else {
            recv_eff
          }
        } else {
          expr.ty.clone()
        }
      }
      CalcitProc::Foldl | CalcitProc::NativeListFoldl => {
        let init_ty = args.get(1).map(|init| resolve_effective_expr_type(init, local_types));
        let cb_ret = args
          .get(2)
          .and_then(|cb| resolve_effective_expr_type(cb, local_types).resolve_to_fn())
          .map(|sig| sig.return_type.clone());
        match (init_ty, cb_ret) {
          (Some(a), Some(b)) => merge_type_evidence(&a, &b),
          (Some(a), None) => a,
          (None, Some(b)) => b,
          (None, None) => expr.ty.clone(),
        }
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
      CalcitProc::NativeListReverse | CalcitProc::NativeListSlice | CalcitProc::NativeListDissoc => args
        .first()
        .map(|xs| resolve_effective_expr_type(xs, local_types))
        .unwrap_or_else(|| expr.ty.clone()),
      CalcitProc::NativeListAssoc => {
        let xs_elem = args
          .first()
          .and_then(|xs| extract_list_elem_type(resolve_effective_expr_type(xs, local_types).as_ref()));
        let val_ty = args.get(2).map(|v| resolve_effective_expr_type(v, local_types));
        match (xs_elem, val_ty) {
          (Some(a), Some(b)) => Arc::new(CalcitTypeAnnotation::List(merge_type_evidence(&a, &b))),
          (Some(a), None) => Arc::new(CalcitTypeAnnotation::List(a)),
          (None, Some(b)) => Arc::new(CalcitTypeAnnotation::List(b)),
          (None, None) => expr.ty.clone(),
        }
      }
      CalcitProc::NativeListConcat => {
        let mut elem_acc = Arc::new(CalcitTypeAnnotation::Never);
        for a in args {
          if let Some(et) = extract_list_elem_type(resolve_effective_expr_type(a, local_types).as_ref()) {
            elem_acc = merge_type_evidence(&elem_acc, &et);
          }
        }
        Arc::new(CalcitTypeAnnotation::List(elem_acc))
      }
      CalcitProc::NativeUnion | CalcitProc::NativeDifference | CalcitProc::NativeSetIntersection => {
        let mut elem_acc = Arc::new(CalcitTypeAnnotation::Never);
        for a in args {
          if let Some(et) = extract_set_elem_type(resolve_effective_expr_type(a, local_types).as_ref()) {
            elem_acc = merge_type_evidence(&elem_acc, &et);
          }
        }
        Arc::new(CalcitTypeAnnotation::Set(elem_acc))
      }
      CalcitProc::NativeMerge => {
        let mut k_acc = Arc::new(CalcitTypeAnnotation::Never);
        let mut v_acc = Arc::new(CalcitTypeAnnotation::Never);
        for a in args {
          if let Some((kt, vt)) = extract_map_kv_types(resolve_effective_expr_type(a, local_types).as_ref()) {
            k_acc = merge_type_evidence(&k_acc, &kt);
            v_acc = merge_type_evidence(&v_acc, &vt);
          }
        }
        Arc::new(CalcitTypeAnnotation::Map(k_acc, v_acc))
      }
      CalcitProc::NativeStr
      | CalcitProc::TurnString
      | CalcitProc::NativeStrSlice
      | CalcitProc::NativeStrReplace
      | CalcitProc::Trim
      | CalcitProc::NativeStrRest => Arc::new(CalcitTypeAnnotation::String),
      CalcitProc::NativeStrFirst | CalcitProc::NativeStrNth => Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
      )),
      CalcitProc::Pow | CalcitProc::NativeStrFindIndex | CalcitProc::NativeStrCompare => Arc::new(CalcitTypeAnnotation::Number),
      CalcitProc::IsInteger
      | CalcitProc::NativeStrContains
      | CalcitProc::NativeStrIncludes
      | CalcitProc::StartsWith
      | CalcitProc::EndsWith
      | CalcitProc::NativeListContains
      | CalcitProc::NativeListIncludes => Arc::new(CalcitTypeAnnotation::Bool),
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

#[derive(Clone, Debug)]
struct ImplMethodFnEntry {
  owner: String,
  func: PerceusFn,
  param_types: Vec<ValType>,
  ret_type: ValType,
}

#[derive(Clone, Debug)]
enum ImplMethodTarget {
  ImplFn(usize),
  UserFn(String, String),
}

#[derive(Clone, Debug)]
struct DynVtableEntry {
  concrete_key: String,
  concrete_ty: Arc<CalcitTypeAnnotation>,
}

fn find_trait_method_sig_raw(trait_def: &CalcitTrait, clean_method: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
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
struct TraitMethodSlot {
  declaring_trait: Arc<CalcitTrait>,
  declaring_trait_key: String,
  method_name: String,
  method_sig: Arc<CalcitFnTypeAnnotation>,
}

#[derive(Clone, Debug)]
struct DynTraitInfo {
  trait_key: String,
  methods: Vec<TraitMethodSlot>,
  vtables: Vec<DynVtableEntry>,
  vtable_by_type: HashMap<String, u32>,
  table_base: u32,
}

#[derive(Clone, Debug)]
struct DynVtableTrampoline {
  table_idx: u32,
  trait_key: String,
  declaring_trait_key: String,
  method_name: String,
  method_sig: Arc<CalcitFnTypeAnnotation>,
  concrete_key: String,
  concrete_ty: Arc<CalcitTypeAnnotation>,
}

#[derive(Default)]
struct TypeRegistry {
  next_desc_id: i32,
  next_table_idx: u32,
  named_structs: HashMap<String, Arc<CalcitStructDef>>,
  struct_namespaces: HashMap<String, String>,
  named_enums: HashMap<String, Arc<CalcitEnumDef>>,
  enum_namespaces: HashMap<String, String>,
  named_traits: HashMap<String, Arc<CalcitTrait>>,
  trait_namespaces: HashMap<String, String>,
  collected_nominal_keys: HashSet<String>,
  known_user_fns: HashSet<(String, String)>,
  consts: HashMap<(String, String), PerceusExpr>,
  struct_keys: BTreeMap<String, usize>,
  structs: Vec<StructLayout>,
  enum_keys: BTreeMap<String, usize>,
  enums: Vec<EnumLayout>,
  closure_keys: BTreeMap<String, usize>,
  closures: Vec<ClosureLayout>,
  lambda_by_ptr: HashMap<usize, usize>,
  lambdas: Vec<LambdaEntry>,
  global_wrapper_by_target: BTreeMap<(String, String), usize>,
  global_fn_wrappers: Vec<GlobalFnWrapper>,
  impl_method_fns: Vec<ImplMethodFnEntry>,
  impl_methods_by_type_trait: HashMap<(String, String, String), ImplMethodTarget>,
  impl_methods_by_type_name: HashMap<(String, String), ImplMethodTarget>,
  dyn_traits: BTreeMap<String, DynTraitInfo>,
  dyn_trampolines: Vec<DynVtableTrampoline>,
  any_type_ids: BTreeMap<String, i32>,
  boxed_any_types: BTreeMap<i32, Arc<CalcitTypeAnnotation>>,
  tag_ids: BTreeMap<String, i32>,
  rodata: Vec<u8>,
  string_pool: HashMap<Vec<u8>, (i32, i32)>,
  uses_heap_list: bool,
  uses_heap_set: bool,
  uses_heap_map: bool,
  uses_any_box: bool,
  uses_dyn_box: bool,
  uses_str_format: bool,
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
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.resolve_struct_template(struct_def, expanded.as_ref());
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
        None
      }
      CalcitTypeAnnotation::TypeSlot(slot) => {
        resolve_type_slot(slot.as_ref()).and_then(|resolved| self.resolve_struct_template(None, resolved.as_ref()))
      }
      _ => None,
    }
  }

  fn resolve_enum_template(&self, enum_def: Option<&Arc<CalcitEnumDef>>, ty: &CalcitTypeAnnotation) -> Option<EnumTemplate> {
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
    let size_tag = compute_header_size_tag(total_bytes);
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
    let size_tag = compute_header_size_tag(total_bytes);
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

  fn register_closure_spec(&mut self, captures: &[(ValType, RcOwnershipClass)]) -> usize {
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

  fn register_global_fn_wrapper(&mut self, ns: &str, def_name: &str) -> Option<u32> {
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

  fn trait_canonical_key(&self, trait_def: &CalcitTrait) -> String {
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

  fn monomorphized_type_key(&self, ty: &CalcitTypeAnnotation, depth: usize) -> Option<String> {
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

  fn resolve_canonical_any_key(&self, ty: &CalcitTypeAnnotation, precomputed_key: &str) -> Option<String> {
    if let Some(key) = self.monomorphized_type_key(ty, 0) {
      return Some(key);
    }
    (!precomputed_key.is_empty()).then(|| precomputed_key.to_owned())
  }

  fn intern_any_type_id(&mut self, key: String) -> i32 {
    if let Some(&id) = self.any_type_ids.get(&key) {
      return id;
    }
    let id = (self.any_type_ids.len() + 1) as i32;
    self.any_type_ids.insert(key, id);
    id
  }

  fn lookup_any_type_id(&self, ty: &CalcitTypeAnnotation, precomputed_key: &str) -> Option<i32> {
    let key = self.resolve_canonical_any_key(ty, precomputed_key)?;
    self.any_type_ids.get(&key).copied()
  }

  fn resolve_nominal_base_key(&self, ty: &CalcitTypeAnnotation) -> Option<String> {
    if let Some(tmpl) = self.resolve_struct_template(None, ty) {
      return Some(format!("struct:{}", tmpl.base_key));
    }
    if let Some(tmpl) = self.resolve_enum_template(None, ty) {
      return Some(format!("enum:{}", tmpl.base_key));
    }
    None
  }

  fn resolve_short_receiver_type_in_ns(&self, ns: &str, type_short: &str) -> Option<Arc<CalcitTypeAnnotation>> {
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
      return Some(Arc::new(CalcitTypeAnnotation::StructValue(s.clone())));
    }
    if let Some(e) = self.named_enums.get(&qualified) {
      return Some(Arc::new(CalcitTypeAnnotation::EnumValue(e.clone())));
    }
    if let Some((target_ns, target_def)) = calcit_core::program::resolve_type_name_in_ns(ns, type_short) {
      let imported_q = format!("{target_ns}/{target_def}");
      if let Some(s) = self.named_structs.get(&imported_q) {
        return Some(Arc::new(CalcitTypeAnnotation::StructValue(s.clone())));
      }
      if let Some(e) = self.named_enums.get(&imported_q) {
        return Some(Arc::new(CalcitTypeAnnotation::EnumValue(e.clone())));
      }
      let cand = CalcitTypeAnnotation::TypeRef(Arc::from(imported_q.as_str()), Arc::new(Vec::new()));
      if let Some(exp) = unwrap_schema_alias(&cand) {
        return Some(exp);
      }
    }
    if let Some(s) = self.named_structs.get(type_short) {
      return Some(Arc::new(CalcitTypeAnnotation::StructValue(s.clone())));
    }
    if let Some(e) = self.named_enums.get(type_short) {
      return Some(Arc::new(CalcitTypeAnnotation::EnumValue(e.clone())));
    }
    let cand = CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(Vec::new()));
    unwrap_schema_alias(&cand)
  }

  fn collect_trait_method_slots(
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

  fn trait_method_slots(&self, trait_def: &Arc<CalcitTrait>) -> Vec<TraitMethodSlot> {
    let mut visited_traits = HashSet::new();
    let mut seen_methods = HashSet::new();
    let mut out = Vec::new();
    self.collect_trait_method_slots(trait_def, &mut visited_traits, &mut seen_methods, &mut out);
    out
  }

  fn lookup_impl_method_for_exact_trait(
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

  fn lookup_impl_method_target(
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

  fn resolve_full_trait<'b>(&'b self, trait_def: &'b Arc<CalcitTrait>) -> &'b Arc<CalcitTrait> {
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

  fn register_dyn_box(&mut self, trait_def: &Arc<CalcitTrait>, concrete_ty: &Arc<CalcitTypeAnnotation>) -> Option<u32> {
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

  fn lookup_dyn_vtable_id(&self, trait_def: &CalcitTrait, concrete_ty: &CalcitTypeAnnotation) -> Option<u32> {
    let trait_key = self.trait_canonical_key(trait_def);
    let concrete_key = self.monomorphized_type_key(concrete_ty, 0)?;
    self
      .dyn_traits
      .get(&trait_key)
      .and_then(|info| info.vtable_by_type.get(&concrete_key).copied())
  }

  fn finalize_dyn_vtables(&mut self) {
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

  fn ensure_scalar_format_strings(&mut self) {
    if !self.uses_str_format {
      return;
    }
    for lit in ["true", "false", "nil", "&unit", "", " ", "\n"] {
      self.intern_string(lit.as_bytes());
    }
    let tag_names: Vec<String> = self.tag_ids.keys().cloned().collect();
    for name in tag_names {
      self.intern_string(name.as_bytes());
      self.intern_string(format!(":{name}").as_bytes());
    }
  }

  fn collect_program(&mut self, program: &PerceusProgram) {
    // Pass 1: index nominal StructDef / EnumDef / TraitDef entries, compilable Function names, and Consts.
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        match &def.kind {
          PerceusDefKind::StructDef(s) => {
            self.named_structs.insert(format!("{ns}/{def_name}"), s.clone());
            self.named_structs.entry(def_name.to_string()).or_insert_with(|| s.clone());
            self.struct_namespaces.entry(def_name.to_string()).or_insert_with(|| ns.to_string());
          }
          PerceusDefKind::EnumDef(e) => {
            self.named_enums.insert(format!("{ns}/{def_name}"), e.clone());
            self.named_enums.entry(def_name.to_string()).or_insert_with(|| e.clone());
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
    self.finalize_dyn_vtables();
  }

  fn collect_type(&mut self, ty: &CalcitTypeAnnotation) {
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
      CalcitTypeAnnotation::Ref(elem, _) | CalcitTypeAnnotation::Nullable(elem, _) | CalcitTypeAnnotation::Variadic(elem) => {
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
      CalcitTypeAnnotation::Tuple(items) | CalcitTypeAnnotation::Struct(_, items) | CalcitTypeAnnotation::Enum(_, items) => {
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
      CalcitTypeAnnotation::DynTrait(_) => {
        self.uses_dyn_box = true;
      }
      _ => {}
    }

    if let Some(tmpl) = self.resolve_struct_template(None, ty) {
      self.register_struct_spec(None, ty, None);
      let visit_key = self
        .compute_struct_spec(None, ty, None)
        .map(|(k, _)| k)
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
        .map(|(k, _)| k)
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

  fn collect_option_for_elem(&mut self, elem_ty: Arc<CalcitTypeAnnotation>) {
    let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem_ty]));
    self.collect_type(&opt_ty);
  }

  fn collect_expr(&mut self, owner: &str, expr: &PerceusExpr, local_types: &mut LocalEffTypeMap) {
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
      PerceusExprKind::GlobalRef { ns, def, .. } => {
        self.register_global_fn_wrapper(ns.as_ref(), def.as_ref());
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
            self.register_enum_spec(enum_def.as_ref(), ty.as_ref(), None);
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
            let actual: Vec<(ValType, RcOwnershipClass)> = payloads
              .iter()
              .map(|p| {
                let p_eff = resolve_effective_expr_type(p, local_types);
                (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
              })
              .collect();
            self.register_enum_spec(enum_def.as_ref(), layout_ty, Some((variant, *variant_index, &actual)));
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
          if matches!(
            callee_def.as_ref(),
            "str" | "to-string" | "println" | "echo" | "eprintln" | "replace"
          ) {
            self.uses_str_format = true;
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
        }
        for a in args {
          self.collect_expr(owner, a, local_types);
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
          CalcitProc::NativeStr | CalcitProc::TurnString | CalcitProc::NativeStrReplace => {
            self.uses_str_format = true;
          }
          CalcitProc::NativeListReverse
          | CalcitProc::NativeListSlice
          | CalcitProc::NativeListConcat
          | CalcitProc::NativeListAssoc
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
        if matches!(method.as_ref(), "to-string" | ".to-string") {
          self.uses_str_format = true;
        }
        if matches!(method.as_ref(), "append" | "prepend")
          && args.first().is_some_and(|a| {
            let a_eff = resolve_effective_expr_type(a, local_types);
            effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_list = true;
        }
        if method.as_ref() == "include"
          && args.iter().any(|a| {
            let a_eff = resolve_effective_expr_type(a, local_types);
            effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_set = true;
        }
        if method.as_ref() == "assoc"
          && extract_map_kv_types(recv_eff.as_ref()).is_some()
          && args.iter().any(|a| {
            let a_eff = resolve_effective_expr_type(a, local_types);
            effective_ownership(a.ownership, a_eff.as_ref()).is_heap_managed()
          })
        {
          self.uses_heap_map = true;
        }
        if matches!(method.as_ref(), "get" | "first" | "last")
          && let Some(elem_ty) = extract_list_elem_type(recv_eff.as_ref())
        {
          self.collect_option_for_elem(elem_ty);
        }
        if (method.as_ref() == "get" || args.is_empty())
          && let Some((_, val_ty)) = extract_map_kv_types(recv_eff.as_ref())
        {
          if args.is_empty() && method.as_ref() != "len" && method.as_ref() != "count" && method.as_ref() != "empty?" {
            self.intern_tag(&EdnTag::new(method.as_ref()));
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
        if matches!(method.ref_str(), "to-string" | ".to-string") {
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
        let actual: Vec<(ValType, RcOwnershipClass)> = payloads
          .iter()
          .map(|p| {
            let p_eff = resolve_effective_expr_type(p, local_types);
            (wasm_val_type(p_eff.as_ref()), effective_ownership(p.ownership, p_eff.as_ref()))
          })
          .collect();
        self.register_enum_spec(enum_def.as_ref(), eff_expr_ty.as_ref(), Some((variant, *variant_index, &actual)));
        for p in payloads {
          self.collect_expr(owner, p, local_types);
        }
      }
      PerceusExprKind::Match { scrutinee, enum_def, arms } => {
        let scrut_eff = resolve_effective_expr_type(scrutinee, local_types);
        self.register_enum_spec(enum_def.as_ref(), scrut_eff.as_ref(), None);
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
      _ => {}
    }
  }
}

// ---------------------------------------------------------------------------
// Runtime Helper Function Builders
// ---------------------------------------------------------------------------

/// `$alloc(bytes: i32) -> i32`:
/// Aligns `bytes` to 8 bytes (min 16):
/// - Small blocks (`16..=1016` bytes): pops from the exact 8-byte size-class free list
///   or bump-allocates directly.
/// - Large blocks (`>= 1024` bytes, full `u32` capacity): searches/splits the
///   address-ordered coalescing large-block free list, or bump-allocates an 8-byte
///   prefix `[usable_bytes: u32, 0: u32]` immediately before the 8-byte aligned `ptr`.
///
/// Initializes `rc = 1` and increments `$live_allocs` and `$total_allocs`.
fn build_rt_alloc() -> Function {
  // Param 0: bytes (i32)
  // Local 1: bucket (i32)
  // Local 2: head_or_prev (i32)
  // Local 3: ptr_or_cur (i32)
  // Local 4: new_end_or_usable (i32)
  // Local 5: cur_bytes_or_split (i32)
  // Local 6: chunk_bytes (i32)
  // Local 7: next_raw (i32)
  let mut f = Function::new([(7, ValType::I32)]);

  // Trap on negative sizes or sizes that would overflow 8-byte alignment + 8-byte large prefix.
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(i32::MAX - 15));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Unreachable);
  f.instruction(&Instruction::End);

  // bytes = (bytes + 7) & !7
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(7));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(0));

  // if bytes <u MIN_ALLOC_BYTES { bytes = MIN_ALLOC_BYTES }
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
  f.instruction(&Instruction::LocalSet(0));
  f.instruction(&Instruction::End);

  // bucket = bytes >> 3
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32ShrU);
  f.instruction(&Instruction::LocalSet(1));

  // Small blocks (`bytes < 1024`): segregated 8-byte size classes.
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

      // Initialize rc = 1 and size_tag = bytes
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
      emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // Bump-allocate small block from $heap_ptr.
    f.instruction(&Instruction::GlobalGet(GLOBAL_HEAP_PTR));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::MemorySize(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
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

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::GlobalSet(GLOBAL_HEAP_PTR));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
    emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Large blocks (`bytes >= 1024`): search address-ordered coalescing free list.
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(2)); // prev_raw = 0
  f.instruction(&Instruction::I32Const(LARGE_FREE_LIST_HEAD));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalSet(3)); // cur_raw = head

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalSet(4)); // cur_usable

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(7)); // next_raw

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // Split remainder when `cur_usable - bytes >= LARGE_BLOCK_MIN_SPLIT_REM` (1032).
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_MIN_SPLIT_REM));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        // split_raw = cur_raw + 8 + bytes
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(5));

        // split_raw.usable = (cur_usable - bytes) - 8
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(4)));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalSet(7));

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        // If roving finger pointed at `cur_raw`, advance it to `split_raw` (still in free list).
        f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        // Whole unlink of `cur_raw`: if roving finger pointed at `cur_raw`, step back to `prev_raw` (0 or valid node).
        f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::I32Const(LARGE_FREE_LIST_HEAD));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Store(mem_i32(0)));
      }
      f.instruction(&Instruction::End);

      // ptr = cur_raw + 8
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalTee(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_KIND_ONLY));
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
      emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // Bump-allocate large block: chunk_bytes = bytes + 8
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(6));

  f.instruction(&Instruction::GlobalGet(GLOBAL_HEAP_PTR));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Unreachable);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::MemorySize(0));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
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

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::GlobalSet(GLOBAL_HEAP_PTR));

  // Prefix at raw_ptr: [bytes: u32, 0: u32]
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Store(mem_i32(0)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  // Object pointer = raw_ptr + 8
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Store(mem_i32(0)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_KIND_ONLY));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
  emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}

/// `$free(ptr: i32)`:
/// Returns `ptr` to either the small size-class free list (`< 1024` bytes) or the
/// address-ordered coalescing large-block free list (`>= 1024` bytes), and decrements `$live_allocs`.
fn build_rt_free() -> Function {
  // Param 0: ptr (i32)
  // Local 1: bucket (i32)
  // Local 2: head_or_prev (i32)
  // Local 3: raw_ptr (i32)
  // Local 4: cur_raw (i32)
  // Local 5: usable (i32)
  let mut f = Function::new([(5, ValType::I32)]);

  // bucket = ((load_i32(ptr + 4) >>> 16) & 0xFFFF) >>> 3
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
  f.instruction(&Instruction::Else);
  {
    // raw_ptr = ptr - 8
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(3));

    // Start from roving finger when `finger != 0 && finger <u raw_ptr` so ascending-order
    // teardowns run in strictly O(1) per `$free` while preserving exact adjacency coalescing.
    f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(2)); // prev_raw = 0
      f.instruction(&Instruction::I32Const(LARGE_FREE_LIST_HEAD));
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::LocalSet(4)); // cur_raw = head
    }
    f.instruction(&Instruction::End);

    // Find insertion point in address-ordered free list: stop when cur_raw == 0 || cur_raw >=u raw_ptr
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Coalesce with immediate successor `cur_raw` if `cur_raw != 0 && raw_ptr + 8 + usable == cur_raw`.
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
    }
    f.instruction(&Instruction::End);

    // Link or coalesce with predecessor `prev_raw`.
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::I32Const(LARGE_FREE_LIST_HEAD));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
    }
    f.instruction(&Instruction::End);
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
/// closure captures, `List<T>`/`Set<T>` heap elements, or `Map<K, V>` heap keys/values.
fn build_rt_rc_drop_children(registry: &TypeRegistry) -> Function {
  let needs_struct_drop = registry.structs.iter().any(StructLayout::has_heap_fields);
  let needs_enum_drop = registry.enums.iter().any(EnumLayout::has_heap_payloads);
  let needs_closure_drop = registry.closures.iter().any(ClosureLayout::has_heap_captures);
  let needs_list_or_set_drop = registry.uses_heap_list || registry.uses_heap_set;
  let needs_map_drop = registry.uses_heap_map;
  let needs_existential_drop = registry.uses_any_box || registry.uses_dyn_box;
  if !needs_struct_drop
    && !needs_enum_drop
    && !needs_closure_drop
    && !needs_list_or_set_drop
    && !needs_map_drop
    && !needs_existential_drop
  {
    let mut f = Function::new([]);
    f.instruction(&Instruction::End);
    return f;
  }

  // Param 0: ptr (i32)
  // Local 1: desc_id (i32)
  // Local 2: idx_or_variant (i32)
  // Local 3: len (i32)
  // Local 4: entry_addr (i32)
  let mut f = Function::new([(4, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(1));

  if needs_existential_drop {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_ANY));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_DYN_TRAIT));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::Call(FN_RC_DROP));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  if needs_list_or_set_drop {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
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

  if needs_map_drop {
    // DESC_MAP_SH (7), DESC_MAP_HS (8), DESC_MAP_HH (9)
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_MAP_SH));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_MAP_HH));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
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
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(4));

        // Drop heap key when desc_id is DESC_MAP_HS (8) or DESC_MAP_HH (9)
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(DESC_MAP_HS));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::Call(FN_RC_DROP));
        f.instruction(&Instruction::End);

        // Drop heap value when desc_id is DESC_MAP_SH (7) or DESC_MAP_HH (9)
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(DESC_MAP_SH));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(DESC_MAP_HH));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Load(mem_i32(24)));
        f.instruction(&Instruction::Call(FN_RC_DROP));
        f.instruction(&Instruction::End);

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

  for layout in &registry.closures {
    if !layout.has_heap_captures() {
      continue;
    }
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(layout.desc_id));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    for (idx, &(_, own)) in layout.captures.iter().enumerate() {
      if own.is_heap_managed() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(ClosureLayout::capture_offset(idx))));
        f.instruction(&Instruction::Call(FN_RC_DROP));
      }
    }
    f.instruction(&Instruction::Return);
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
/// When `reuse_ptr != 0`, verifies that the reused block's byte capacity matches
/// `bytes` (both for `< 1024`B small blocks and `>= 1024`B large blocks).
/// If matched, increments `$reuse_hits` and returns `reuse_ptr`; if mismatched,
/// frees `reuse_ptr` via `$free` and falls back to `$alloc(bytes)`.
fn build_rt_alloc_reuse() -> Function {
  // Param 0: reuse_ptr (i32)
  // Param 1: bytes (i32)
  // Local 2: aligned_bytes (i32)
  // Local 3: size_tag (i32)
  // Local 4: old_cap (i32)
  let mut f = Function::new([(3, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(i32::MAX - 15));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // aligned_bytes = max((bytes + 7) & -8, MIN_ALLOC_BYTES)
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(7));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(-8));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::End);

      // size_tag = load_i32(reuse_ptr + 4) >>> 16
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(4)));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32ShrU);
      f.instruction(&Instruction::LocalSet(3));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        // Small block target: require exact size_tag == aligned_bytes
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Store(mem_i32(0)));
          emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        // Large block target: require size_tag >= FREE_LIST_MAX_BYTES and old_cap in [aligned_bytes, aligned_bytes + 1032)
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Load(mem_i32(0)));
          f.instruction(&Instruction::LocalTee(4));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::I32Const(LARGE_BLOCK_MIN_SPLIT_REM));
            f.instruction(&Instruction::I32LtU);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Store(mem_i32(0)));
              emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::Return);
            }
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    // Mismatched capacity: reclaim old shell before allocating fresh block.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_FREE));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(FN_ALLOC));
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
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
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
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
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
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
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

fn emit_map_entry_rc_dups(f: &mut Function, desc_local: u32, entry_addr_local: u32) {
  // Key is heap when desc == DESC_MAP_HS (8) or DESC_MAP_HH (9)
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_HS));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(entry_addr_local));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::Call(FN_RC_DUP));
  f.instruction(&Instruction::End);

  // Value is heap when desc == DESC_MAP_SH (7) or DESC_MAP_HH (9)
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_SH));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_HH));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(entry_addr_local));
  f.instruction(&Instruction::I32Load(mem_i32(24)));
  f.instruction(&Instruction::Call(FN_RC_DUP));
  f.instruction(&Instruction::End);
}

fn emit_map_entry_rc_drops(f: &mut Function, desc_local: u32, entry_addr_local: u32) {
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_HS));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(entry_addr_local));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_SH));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_HH));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(entry_addr_local));
  f.instruction(&Instruction::I32Load(mem_i32(24)));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::End);
}

/// `$map_prepare_insert(m: i32, desc_id: i32, count_reuse: i32) -> i32`:
/// Prepares a `Map<K, V>` buffer to write a new `(K, V)` entry at index `old_len`:
/// - `rc == 1 && len < cap`: mutates in place (optionally incrementing `$reuse_hits`).
/// - `rc == 1 && len == cap`: grows buffer without child RC churn and frees `m`.
/// - `rc > 1`: allocates persistent copy, `$rc_dup`s shared heap keys/values, and `$rc_drop`s `m`.
fn build_rt_map_prepare_insert() -> Function {
  // Params: 0=m, 1=desc_id, 2=count_reuse
  // Locals: 3=len, 4=cap, 5=new_cap, 6=aligned_bytes, 7=dst, 8=i, 9=entry_addr
  let mut f = Function::new([(7, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(4));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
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

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // Unique grow: new_cap = select(4, cap << 1, cap < 2)
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalTee(5));

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(6));

    f.instruction(&Instruction::Call(FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    emit_header_word1_local_desc(&mut f, 6, 1);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_FREE));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1): new_cap = len + 1
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(5));

  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(6));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(7));
  emit_header_word1_local_desc(&mut f, 6, 1);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(9));

      emit_map_entry_rc_dups(&mut f, 1, 9);

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::End);
  f
}

/// `$map_prepare_overwrite(m: i32, idx: i32, desc_id: i32, count_reuse: i32) -> i32`:
/// Prepares a `Map<K, V>` buffer to overwrite existing entry `idx` with new `(K, V)`:
/// - `rc == 1`: drops the old heap key & value at `idx`, updates `desc_id`, increments
///   `$reuse_hits` when `count_reuse != 0`, and returns `m` for in-place write.
/// - `rc > 1`: allocates persistent copy, `$rc_dup`s all entries except `idx`, drops `m`,
///   and returns `dst` for writing the replacement `(K, V)` at `idx`.
fn build_rt_map_prepare_overwrite() -> Function {
  // Params: 0=m, 1=idx, 2=desc_id, 3=count_reuse
  // Locals: 4=len, 5=aligned_bytes, 6=dst, 7=j, 8=entry_addr, 9=old_desc
  let mut f = Function::new([(6, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(4)));
    f.instruction(&Instruction::I32Const(0xFFFF));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(8));

    emit_map_entry_rc_drops(&mut f, 9, 8);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(4)));
    f.instruction(&Instruction::I32Const(-65536));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0xFFFF));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1)
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(4));

  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(5));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  emit_header_word1_local_desc(&mut f, 5, 2);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(7));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(8));
      emit_map_entry_rc_dups(&mut f, 2, 8);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  f
}

/// `$map_remove_at(m: i32, idx: i32, desc_id: i32) -> i32`:
/// Removes entry `idx` from `Map<K, V>` (in place when `rc == 1`, persistent copy when `rc > 1`).
fn build_rt_map_remove_at() -> Function {
  // Params: 0=m, 1=idx, 2=desc_id
  // Locals: 3=len, 4=new_len, 5=rem, 6=aligned_bytes, 7=dst, 8=j, 9=entry_addr, 10=old_desc
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(10));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));

    emit_map_entry_rc_drops(&mut f, 10, 9);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Const(32));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1)
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(6));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(7));
  emit_header_word1_local_desc(&mut f, 6, 2);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(8));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));

    emit_map_entry_rc_dups(&mut f, 2, 9);

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::End);
  f
}

/// `$set_remove_at(s: i32, idx: i32, desc_id: i32) -> i32`:
/// Removes element `idx` from `Set<T>` (in place when `rc == 1`, persistent copy when `rc > 1`).
fn build_rt_set_remove_at() -> Function {
  // Params: 0=s, 1=idx, 2=desc_id
  // Locals: 3=len, 4=new_len, 5=rem, 6=aligned_bytes, 7=dst, 8=j, 9=old_desc
  let mut f = Function::new([(7, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(9));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::Call(FN_RC_DROP));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1)
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(6));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(7));
  emit_header_word1_local_desc(&mut f, 6, 2);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::Call(FN_RC_DUP));

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::End);
  f
}

fn build_global_fn_wrapper(info: &UserFnInfo) -> Function {
  // Param 0: env_ptr (i32)
  // Params 1..=N: info.param_types
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  for i in 0..info.param_types.len() {
    f.instruction(&Instruction::LocalGet((1 + i) as u32));
  }
  f.instruction(&Instruction::Call(info.func_idx));
  f.instruction(&Instruction::End);
  f
}

struct RtCallShiftReencoder {
  import_offset: u32,
}

impl wasm_encoder::reencode::Reencode for RtCallShiftReencoder {
  type Error = std::convert::Infallible;

  fn function_index(&mut self, func: u32) -> Result<u32, wasm_encoder::reencode::Error<Self::Error>> {
    if func < RUNTIME_FN_COUNT {
      Ok(func + self.import_offset)
    } else {
      Ok(func)
    }
  }
}

fn emit_rt_fn(code_sec: &mut CodeSection, f: Function, import_offset: u32) {
  if import_offset == 0 {
    code_sec.function(&f);
    return;
  }
  let mut tmp_mod = Module::new();
  let mut tmp_ty = TypeSection::new();
  tmp_ty.ty().function([], []);
  let mut tmp_fn = FunctionSection::new();
  tmp_fn.function(0);
  let mut tmp_code = CodeSection::new();
  tmp_code.function(&f);
  tmp_mod.section(&tmp_ty);
  tmp_mod.section(&tmp_fn);
  tmp_mod.section(&tmp_code);
  let bytes = tmp_mod.finish();
  for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
    if let wasmparser::Payload::CodeSectionEntry(body) = payload.expect("valid internal runtime WASM function") {
      let mut reencoder = RtCallShiftReencoder { import_offset };
      wasm_encoder::reencode::Reencode::parse_function_body(&mut reencoder, code_sec, body)
        .expect("reencode runtime WASM function with import offset");
      return;
    }
  }
  unreachable!("temporary CodeSection always contains 1 function");
}

/// `$str_char_to_byte(s: i32, char_idx: i32) -> i32`:
/// Non-consuming borrow helper returning the UTF-8 byte offset (`0..=byte_len`)
/// corresponding to `char_idx` Unicode scalar values in `s`.
fn build_rt_str_char_to_byte() -> Function {
  // Params: 0=s, 1=char_idx
  // Locals: 2=byte_len, 3=byte_off, 4=seen, 5=b, 6=step
  let mut f = Function::new([(5, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32LeS);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
    f.instruction(&Instruction::LocalTee(5));

    // step = b < 0x80 ? 1 : (b < 0xE0 ? 2 : (b < 0xF0 ? 3 : 4))
    f.instruction(&Instruction::I32Const(0x80));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0xE0));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0xF0));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}

fn emit_scratch_literal_return(f: &mut Function, text: &[u8]) {
  for (i, &b) in text.iter().enumerate() {
    f.instruction(&Instruction::I32Const(F64_FMT_SCRATCH_BASE + (i as i32)));
    f.instruction(&Instruction::I32Const(b as i32));
    f.instruction(&Instruction::I32Store8(mem_u8(0)));
  }
  f.instruction(&Instruction::I32Const(F64_FMT_SCRATCH_BASE));
  f.instruction(&Instruction::I32Const(text.len() as i32));
  f.instruction(&Instruction::Call(FN_STR_FROM_RODATA));
  f.instruction(&Instruction::Return);
}

/// `$f64_to_str(val: f64) -> i32`:
/// Formats `val` as a fresh Perceus RC `DESC_STRING` (`NaN`, `inf`, `-inf`, `-0`,
/// integers, fixed decimals in `[1e-6, 1e16)`, and scientific notation outside that range).
fn build_rt_f64_to_str() -> Function {
  // Param 0: val (f64)
  // Locals (i32): 1=neg, 2=pos, 3=width, 4=sci_mode, 5=exp10, 6=exp_abs, 7=cnt
  // Locals (f64): 8=abs_val, 9=int_f64, 10=scale_f64
  // Locals (i64): 11=int_u64, 12=frac_u64, 13=scale_u64
  let mut f = Function::new([(7, ValType::I32), (3, ValType::F64), (3, ValType::I64)]);

  // NaN
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"NaN");
  f.instruction(&Instruction::End);

  // +inf
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"inf");
  f.instruction(&Instruction::End);

  // -inf
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::NEG_INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"-inf");
  f.instruction(&Instruction::End);

  // -0.0
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I64ReinterpretF64);
  f.instruction(&Instruction::I64Const(i64::MIN));
  f.instruction(&Instruction::I64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"-0");
  f.instruction(&Instruction::End);

  // +0.0
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"0");
  f.instruction(&Instruction::End);

  // neg = val < 0.0; abs_val = abs(val); pos = F64_FMT_SCRATCH_END - 1
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::LocalSet(1));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::LocalSet(8));

  f.instruction(&Instruction::I32Const(F64_FMT_SCRATCH_END - 1));
  f.instruction(&Instruction::LocalSet(2));

  // sci_mode = (abs_val >= 1e16) || (abs_val < 1e-6)
  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::F64Const(Ieee64::from(1e16)));
  f.instruction(&Instruction::F64Ge);
  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::F64Const(Ieee64::from(1e-6)));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Normalize abs_val into [1.0, 10.0) using exact powers of 10 where possible.
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(5));

    // while abs_val >= 1e16 { abs_val /= 1e16; exp10 += 16; }
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::F64Const(Ieee64::from(1e16)));
      f.instruction(&Instruction::F64Lt);
      f.instruction(&Instruction::BrIf(1));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::F64Const(Ieee64::from(1e16)));
      f.instruction(&Instruction::F64Div);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // while abs_val >= 10.0 { abs_val /= 10.0; exp10 += 1; }
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::F64Const(Ieee64::from(10.0)));
      f.instruction(&Instruction::F64Lt);
      f.instruction(&Instruction::BrIf(1));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::F64Const(Ieee64::from(10.0)));
      f.instruction(&Instruction::F64Div);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // while abs_val < 1e-16 { abs_val *= 1e16; exp10 -= 16; }
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::F64Const(Ieee64::from(1e-16)));
      f.instruction(&Instruction::F64Ge);
      f.instruction(&Instruction::BrIf(1));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::F64Const(Ieee64::from(1e16)));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // while abs_val < 1.0 { abs_val *= 10.0; exp10 -= 1; }
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
      f.instruction(&Instruction::F64Ge);
      f.instruction(&Instruction::BrIf(1));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::F64Const(Ieee64::from(10.0)));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // scaled = nearest(abs_val * 1e12) in [1e12, 1e13], guaranteed < u64::MAX
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::F64Const(Ieee64::from(1_000_000_000_000.0)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::F64Nearest);
    f.instruction(&Instruction::I64TruncF64U);
    f.instruction(&Instruction::LocalTee(12));
    f.instruction(&Instruction::I64Const(10_000_000_000_000));
    f.instruction(&Instruction::I64GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I64Const(1));
      f.instruction(&Instruction::LocalSet(11));
      f.instruction(&Instruction::I64Const(0));
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(5));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I64Const(1_000_000_000_000));
      f.instruction(&Instruction::I64DivU);
      f.instruction(&Instruction::LocalSet(11));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I64Const(1_000_000_000_000));
      f.instruction(&Instruction::I64RemU);
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::LocalSet(3));
    }
    f.instruction(&Instruction::End);

    // Emit `e[+-]exp10` suffix right-to-left
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32LtS);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(10));
      f.instruction(&Instruction::I32RemU);
      f.instruction(&Instruction::I32Const(b'0' as i32));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store8(mem_u8(0)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalSet(2));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(10));
      f.instruction(&Instruction::I32DivU);
      f.instruction(&Instruction::LocalTee(6));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::BrIf(1));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32LtS);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(b'-' as i32));
      f.instruction(&Instruction::I32Store8(mem_u8(0)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalSet(2));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(b'e' as i32));
    f.instruction(&Instruction::I32Store8(mem_u8(0)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(2));
  }
  f.instruction(&Instruction::Else);
  {
    // Fixed/integer range: abs_val in [1e-6, 1e16), so trunc(abs_val) < 1e16 < u64::MAX.
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::F64Trunc);
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::I64TruncF64U);
    f.instruction(&Instruction::LocalSet(11));

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I64Const(0));
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(3));
    }
    f.instruction(&Instruction::Else);
    {
      // Count integer digits of int_u64 so total significant digits stay <= 15 (frac places <= 12).
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalSet(13));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I64Eqz);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I64Const(10));
        f.instruction(&Instruction::I64DivU);
        f.instruction(&Instruction::LocalSet(13));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      // width = clamp(15 - cnt, 0, 12)
      f.instruction(&Instruction::I32Const(15));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(3));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32LtS);
      f.instruction(&Instruction::Select);
      f.instruction(&Instruction::LocalTee(3));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtS);
      f.instruction(&Instruction::Select);
      f.instruction(&Instruction::LocalSet(3));

      // scale = 10^width
      f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
      f.instruction(&Instruction::LocalSet(10));
      f.instruction(&Instruction::I64Const(1));
      f.instruction(&Instruction::LocalSet(13));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::F64Const(Ieee64::from(10.0)));
        f.instruction(&Instruction::F64Mul);
        f.instruction(&Instruction::LocalSet(10));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I64Const(10));
        f.instruction(&Instruction::I64Mul);
        f.instruction(&Instruction::LocalSet(13));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::F64Sub);
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::F64Nearest);
      f.instruction(&Instruction::I64TruncF64U);
      f.instruction(&Instruction::LocalTee(12));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I64GeU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I64Const(1));
        f.instruction(&Instruction::I64Add);
        f.instruction(&Instruction::LocalSet(11));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::LocalSet(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // Strip trailing fractional zeros
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64RemU);
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64Ne);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64DivU);
    f.instruction(&Instruction::LocalSet(12));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // Emit fractional digits + '.' if width > 0
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I64Const(10));
      f.instruction(&Instruction::I64RemU);
      f.instruction(&Instruction::I32WrapI64);
      f.instruction(&Instruction::I32Const(b'0' as i32));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store8(mem_u8(0)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalSet(2));

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I64Const(10));
      f.instruction(&Instruction::I64DivU);
      f.instruction(&Instruction::LocalSet(12));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(b'.' as i32));
    f.instruction(&Instruction::I32Store8(mem_u8(0)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(2));
  }
  f.instruction(&Instruction::End);

  // Emit integer part right-to-left (at least 1 digit for 0)
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64RemU);
    f.instruction(&Instruction::I32WrapI64);
    f.instruction(&Instruction::I32Const(b'0' as i32));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store8(mem_u8(0)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I64Const(10));
    f.instruction(&Instruction::I64DivU);
    f.instruction(&Instruction::LocalTee(11));
    f.instruction(&Instruction::I64Eqz);
    f.instruction(&Instruction::BrIf(1));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // Leading '-' if negative
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(b'-' as i32));
    f.instruction(&Instruction::I32Store8(mem_u8(0)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(2));
  }
  f.instruction(&Instruction::End);

  // start = pos + 1; len = F64_FMT_SCRATCH_END - start
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::I32Const(F64_FMT_SCRATCH_END));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::Call(FN_STR_FROM_RODATA));
  f.instruction(&Instruction::End);
  f
}

/// `$pow_f64(base: f64, exp: f64) -> f64`:
/// Pure-WASM IEEE-754 exponentiation supporting integer fast paths, exact roots,
/// large/infinite exponents, and general real `exp2(exp * log2(base))`.
fn build_rt_pow_f64() -> Function {
  // Params: 0=base(f64), 1=exp(f64)
  // Locals (i32): 2=neg, 3=n, 4=i, 5=n1, 6=n2
  // Locals (i64): 7=bits
  // Locals (f64): 8=acc, 9=cur, 10=sign, 11=abs_base, 12=m, 13=u, 14=u2, 15=z, 16=term
  let mut f = Function::new([(5, ValType::I32), (1, ValType::I64), (9, ValType::F64)]);

  // IEEE-754: pow(x, ±0.0) == 1.0 and pow(1.0, y) == 1.0 (even when the other arg is NaN).
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // NaN propagation
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::NAN)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // IEEE-754: pow(-1.0, ±inf) == 1.0
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // Fast exact binary exponentiation for finite integer exponents in [-2147483647, 2147483647].
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Trunc);
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(2_147_483_647.0)));
  f.instruction(&Instruction::F64Le);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Lt);
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Abs);
    f.instruction(&Instruction::I32TruncF64U);
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::LocalSet(9));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32ShrU);
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Exact square/fourth-root fast paths when base > 0.0
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Gt);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.5)));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(-0.5)));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.25)));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(-0.25)));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // Zero base (`±0.0`)
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Determine sign and |base|; negative base with non-integer finite exponent yields NaN.
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::LocalSet(10));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::LocalSet(11));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Abs);
    f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    f.instruction(&Instruction::F64Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::F64Trunc);
      f.instruction(&Instruction::F64Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::F64Const(Ieee64::from(f64::NAN)));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Odd large integer check: exp * 0.5 != trunc(exp * 0.5)
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::F64Const(Ieee64::from(0.5)));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::LocalTee(15));
      f.instruction(&Instruction::LocalGet(15));
      f.instruction(&Instruction::F64Trunc);
      f.instruction(&Instruction::F64Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::F64Const(Ieee64::from(-1.0)));
      f.instruction(&Instruction::LocalSet(10));
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // |base| == 1.0 (e.g. pow(-1.0, 1e20) == 1.0)
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // Infinite |base| or infinite exp
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // (abs_base > 1.0) == (exp > 0.0) -> +inf else 0.0
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // General finite positive base `abs_base` and finite `exp`: compute `log2(abs_base)`.
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::from_bits(0x0010_0000_0000_0000))));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::F64Const(Ieee64::from(4_503_599_627_370_496.0)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalSet(11));
    f.instruction(&Instruction::I32Const(-52));
    f.instruction(&Instruction::LocalSet(3));
  }
  f.instruction(&Instruction::End);

  // Extract biased IEEE-754 exponent and mantissa m in [1.0, 2.0)
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::I64ReinterpretF64);
  f.instruction(&Instruction::LocalTee(7));
  f.instruction(&Instruction::I64Const(52));
  f.instruction(&Instruction::I64ShrU);
  f.instruction(&Instruction::I32WrapI64);
  f.instruction(&Instruction::I32Const(0x7FF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::I64Const(0x000F_FFFF_FFFF_FFFF));
  f.instruction(&Instruction::I64And);
  f.instruction(&Instruction::I64Const(0x3FF0_0000_0000_0000));
  f.instruction(&Instruction::I64Or);
  f.instruction(&Instruction::F64ReinterpretI64);
  f.instruction(&Instruction::LocalTee(12));
  f.instruction(&Instruction::F64Const(Ieee64::from(std::f64::consts::SQRT_2)));
  f.instruction(&Instruction::F64Gt);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.5)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
  }
  f.instruction(&Instruction::End);

  // ln(m) = 2 * u * sum_{j=0..7} u^(2j) / (2j + 1), where u = (m - 1) / (m + 1), |u| <= 0.1716
  f.instruction(&Instruction::LocalGet(12));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::LocalGet(12));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Add);
  f.instruction(&Instruction::F64Div);
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::LocalSet(14));

  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::LocalSet(16)); // term = u
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::LocalSet(8)); // acc = u
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::LocalSet(4)); // denom = 3..=17 step 2
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(17));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalTee(16));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::F64ConvertI32U);
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::F64Add);
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // z = exp * (k + 2.0 * acc * LOG2_E)
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::F64ConvertI32S);
  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::F64Const(Ieee64::from(2.0 * std::f64::consts::LOG2_E)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::F64Add);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::LocalTee(15));

  f.instruction(&Instruction::F64Const(Ieee64::from(1024.0)));
  f.instruction(&Instruction::F64Ge);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(15));
  f.instruction(&Instruction::F64Const(Ieee64::from(-1075.0)));
  f.instruction(&Instruction::F64Le);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // Split z = n + r with n = nearest(z) in [-1075, 1024], t = r * LN_2 in [-0.3466, 0.3466]
  f.instruction(&Instruction::LocalGet(15));
  f.instruction(&Instruction::F64Nearest);
  f.instruction(&Instruction::LocalTee(9));
  f.instruction(&Instruction::I32TruncF64S);
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(15));
  f.instruction(&Instruction::LocalGet(9));
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::F64Const(Ieee64::from(std::f64::consts::LN_2)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::LocalSet(13)); // t

  // exp(t) = sum_{i=0..14} t^i / i!
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::LocalSet(16)); // term = 1.0
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::LocalSet(8)); // acc = 1.0
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalSet(4));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(14));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::F64ConvertI32U);
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::LocalTee(16));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::F64Add);
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // Scale by 2^n via two normal IEEE-754 factors 2^n1 * 2^n2 (n1 = clamp(n, -1022, 1023), n2 = n - n1)
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::I32LtS);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32Const(-1022));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(-1022));
  f.instruction(&Instruction::I32GtS);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalSet(6));

  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I64ExtendI32U);
  f.instruction(&Instruction::I64Const(52));
  f.instruction(&Instruction::I64Shl);
  f.instruction(&Instruction::F64ReinterpretI64);
  f.instruction(&Instruction::F64Mul);

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I64ExtendI32U);
  f.instruction(&Instruction::I64Const(52));
  f.instruction(&Instruction::I64Shl);
  f.instruction(&Instruction::F64ReinterpretI64);
  f.instruction(&Instruction::F64Mul);

  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::End);
  f
}

/// `$wasi_write_all(fd: i32, ptr: i32, len: i32)`:
/// Writes all `len` bytes at `ptr` to WASI descriptor `fd` via `wasi_snapshot_preview1::fd_write`
/// (imported at WASM function index `0` when `wasi == true`), using scratch `0..12`.
fn build_rt_wasi_write_all(wasi_enabled: bool) -> Function {
  if !wasi_enabled {
    let mut f = Function::new([]);
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);
    return f;
  }
  // Params: 0=fd, 1=ptr, 2=len
  // Local: 3=nwritten
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    // ciovec { buf: 0, buf_len: 4 }, nwritten at 8
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::Call(0)); // imported `wasi_snapshot_preview1::fd_write`
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

struct CompileEnv<'a> {
  registry: &'a TypeRegistry,
  user_fns: &'a HashMap<(String, String), UserFnInfo>,
  impl_fns: &'a [UserFnInfo],
  import_offset: u32,
  wasi: bool,
}

impl<'a> CompileEnv<'a> {
  fn resolve_impl_target(&self, target: &ImplMethodTarget) -> Option<&'a UserFnInfo> {
    match target {
      ImplMethodTarget::ImplFn(idx) => self.impl_fns.get(*idx),
      ImplMethodTarget::UserFn(ns, def) => self.user_fns.get(&(ns.clone(), def.clone())),
    }
  }
}

/// `$any_eq_borrow(a_ptr: i32, b_ptr: i32) -> i32`:
/// Non-consuming structural equality helper for `DESC_ANY` existential boxes.
/// Emitted once as a standalone WASM function so recursive containers holding `Any`
/// (`List<Any>`, nominal structs/enums with `Any` fields) invoke `Call(FN_ANY_EQ_BORROW)`
/// instead of infinitely re-expanding inline `Any` type-tag branches.
fn build_rt_any_eq_borrow(
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let any_ty = Arc::new(CalcitTypeAnnotation::Any);
  let dummy_fn = PerceusFn {
    params: vec![
      PerceusParam {
        sym: Arc::from("a"),
        idx: 0,
        ty: any_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
      },
      PerceusParam {
        sym: Arc::from("b"),
        idx: 1,
        ty: any_ty,
        ownership: RcOwnershipClass::HeapManaged,
      },
    ],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Bool),
    body: Vec::new(),
    export_kind: TypedExportKind::Normal,
    stats: Default::default(),
  };
  let mut cg = FnCodegen::new("$any_eq_borrow", &dummy_fn, false, env, type_sec, sig_cache);
  let a_local = 0u32;
  let b_local = 1u32;

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(1));
  cg.emit(Instruction::Else);
  {
    let tag_a = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_a));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Else);
    {
      let mut open_ifs = 0usize;
      for (&tag_id, concrete_ty) in &env.registry.boxed_any_types {
        cg.emit(Instruction::LocalGet(tag_a));
        cg.emit(Instruction::I32Const(tag_id));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        open_ifs += 1;
        let v_ty = wasm_val_type(concrete_ty.as_ref());
        let pa = cg.alloc_local(v_ty);
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit_load_slot(16, v_ty);
        cg.emit(Instruction::LocalSet(pa));
        let pb = cg.alloc_local(v_ty);
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit_load_slot(16, v_ty);
        cg.emit(Instruction::LocalSet(pb));
        cg.emit_borrowed_equals(concrete_ty.as_ref(), pa, pb, 0)?;
        cg.emit(Instruction::Else);
      }
      cg.emit(Instruction::I32Const(0));
      for _ in 0..open_ifs {
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
      }
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
  Ok(cg.finish())
}

fn build_dyn_vtable_trampoline(tramp: &DynVtableTrampoline, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let target = env
    .registry
    .lookup_impl_method_target(&tramp.concrete_ty, Some(&tramp.declaring_trait_key), &tramp.method_name)
    .or_else(|| {
      (tramp.declaring_trait_key != tramp.trait_key)
        .then(|| {
          env
            .registry
            .lookup_impl_method_target(&tramp.concrete_ty, Some(&tramp.trait_key), &tramp.method_name)
        })
        .flatten()
    })
    .ok_or_else(|| {
      PerceusCodegenError::new(
        format!("{}::{}", tramp.declaring_trait_key, tramp.method_name),
        format!("missing trait implementation method for concrete type `{}`", tramp.concrete_key),
      )
    })?;
  let info = env.resolve_impl_target(target).ok_or_else(|| {
    PerceusCodegenError::new(
      format!("{}::{}", tramp.trait_key, tramp.method_name),
      format!("unresolved function info for concrete type `{}`", tramp.concrete_key),
    )
  })?;

  let tramp_param_count = info.param_types.len() as u32;
  let inner_val_ty = info.param_types.first().copied().unwrap_or(ValType::I32);
  let inner_is_heap = classify_ownership(tramp.concrete_ty.as_ref()).is_heap_managed() && inner_val_ty == ValType::I32;

  // Param 0: dyn_ptr (i32)
  // Params 1..tramp_param_count: method arguments
  // Local tramp_param_count: inner_tmp (inner_val_ty)
  let inner_local = tramp_param_count;
  let mut f = Function::new([(1, inner_val_ty)]);

  f.instruction(&Instruction::LocalGet(0));
  match inner_val_ty {
    ValType::F64 => {
      f.instruction(&Instruction::F64Load(mem_f64(16)));
    }
    ValType::I32 => {
      f.instruction(&Instruction::I32Load(mem_i32(16)));
    }
    _ => unreachable!(),
  }
  f.instruction(&Instruction::LocalSet(inner_local));

  if inner_is_heap {
    f.instruction(&Instruction::LocalGet(inner_local));
    f.instruction(&Instruction::Call(env.import_offset + FN_RC_DUP));
  }
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(env.import_offset + FN_RC_DROP));

  f.instruction(&Instruction::LocalGet(inner_local));
  for p in 1..tramp_param_count {
    f.instruction(&Instruction::LocalGet(p));
  }
  f.instruction(&Instruction::Call(info.func_idx));
  f.instruction(&Instruction::End);
  Ok(f)
}

// ---------------------------------------------------------------------------
// Function & Expression Codegen
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum SetBinOp {
  Union,
  Difference,
  Intersection,
}

#[derive(Clone, Copy)]
struct ReuseSlot {
  reuse_ptr_local: u32,
  src_local: u32,
}

struct FnCodegen<'a> {
  owner: &'a str,
  registry: &'a TypeRegistry,
  user_fns: &'a HashMap<(String, String), UserFnInfo>,
  impl_fns: &'a [UserFnInfo],
  import_offset: u32,
  wasi: bool,
  type_sec: &'a mut TypeSection,
  sig_cache: &'a mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
  param_base: u32,
  wasm_param_count: u32,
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
    has_env_param: bool,
    env: &CompileEnv<'a>,
    type_sec: &'a mut TypeSection,
    sig_cache: &'a mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
  ) -> Self {
    let param_base = u32::from(has_env_param);
    let mut local_scopes: HashMap<PerceusLocal, Vec<u32>> = HashMap::new();
    let mut local_eff_types: LocalEffTypeMap = HashMap::new();
    let mut param_types = Vec::with_capacity(perceus_fn.params.len());
    for (i, param) in perceus_fn.params.iter().enumerate() {
      param_types.push(wasm_val_type(param.ty.as_ref()));
      let key = param.local();
      local_scopes.entry(key.clone()).or_default().push(param_base + (i as u32));
      local_eff_types.entry(key).or_default().push(param.ty.clone());
    }
    let param_count = perceus_fn.params.len() as u32;
    Self {
      owner,
      registry: env.registry,
      user_fns: env.user_fns,
      impl_fns: env.impl_fns,
      import_offset: env.import_offset,
      wasi: env.wasi,
      type_sec,
      sig_cache,
      param_base,
      wasm_param_count: param_base + param_count,
      param_count,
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

  fn intern_sig(&mut self, params: Vec<ValType>, results: Vec<ValType>) -> u32 {
    intern_wasm_sig(self.type_sec, self.sig_cache, params, results)
  }

  fn alloc_local(&mut self, ty: ValType) -> u32 {
    let idx = self.wasm_param_count + self.extra_locals.len() as u32;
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
    let eff = resolve_effective_expr_type(expr, &mut self.local_eff_types);
    unwrap_schema_alias(eff.as_ref()).unwrap_or(eff)
  }

  fn local_wasm_type(&self, wasm_idx: u32) -> ValType {
    if wasm_idx < self.param_base {
      ValType::I32
    } else if wasm_idx < self.wasm_param_count {
      self.param_types[(wasm_idx - self.param_base) as usize]
    } else {
      self.extra_locals[(wasm_idx - self.wasm_param_count) as usize]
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
    let mapped = match instr {
      Instruction::Call(idx) if idx < RUNTIME_FN_COUNT => Instruction::Call(idx + self.import_offset),
      other => other,
    };
    self.instrs.push(mapped);
  }

  fn emit_sequence(&mut self, exprs: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if exprs.is_empty() {
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    let last = exprs.len() - 1;
    for expr in &exprs[..last] {
      let expr_eff = self.effective_type(expr);
      let is_heap =
        effective_ownership(expr.ownership, expr_eff.as_ref()).is_heap_managed() && wasm_val_type(expr_eff.as_ref()) == ValType::I32;
      self.emit_expr(expr)?;
      if is_heap {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }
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

      PerceusExprKind::GlobalRef { ns, def, .. } => {
        let key = (ns.to_string(), def.to_string());
        if let Some(&wrapper_idx) = self.registry.global_wrapper_by_target.get(&key) {
          let table_idx = self.registry.global_fn_wrappers[wrapper_idx].table_idx as i32;
          let kind_and_size = (MIN_ALLOC_BYTES << 16) | (DESC_CLOSURE_SCALAR & 0xFFFF);
          let ptr = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(ptr));
          self.emit(Instruction::I32Const(kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Const(table_idx));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(12)));
          self.emit(Instruction::LocalGet(ptr));
          Ok(())
        } else if let Some(const_expr) = self.registry.consts.get(&key) {
          self.emit_expr(const_expr)
        } else {
          let qualified = format!("{ns}/{def}");
          if self.registry.named_traits.contains_key(&qualified)
            || self.registry.named_structs.contains_key(&qualified)
            || self.registry.named_enums.contains_key(&qualified)
            || self.registry.named_traits.contains_key(def.as_ref())
            || self.registry.named_structs.contains_key(def.as_ref())
            || self.registry.named_enums.contains_key(def.as_ref())
          {
            self.emit(Instruction::I32Const(0));
            Ok(())
          } else {
            Err(PerceusCodegenError::new(
              self.owner,
              format!("unsupported first-class GlobalRef `{ns}/{def}` in Perceus RC WASM prototype backend"),
            ))
          }
        }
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
          self.emit(Instruction::LocalSet(self.param_base + (i as u32)));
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
        self.emit_call_method(eff_ty.as_ref(), None, receiver, method.as_ref(), args)
      }

      PerceusExprKind::TraitCall {
        trait_def,
        trait_ref,
        method,
        receiver,
        args,
      } => {
        let eff_ty = self.effective_type(expr);
        self.emit_expr(trait_ref)?;
        if trait_ref.ownership.is_heap_managed() {
          self.emit(Instruction::Call(FN_RC_DROP));
        } else {
          self.emit(Instruction::Drop);
        }
        self.emit_call_method(eff_ty.as_ref(), trait_def.as_deref(), receiver, method.ref_str(), args)
      }

      PerceusExprKind::CallDynamic { callee, args } => {
        let eff_ty = self.effective_type(expr);
        self.emit_call_dynamic(eff_ty.as_ref(), callee, args)
      }

      PerceusExprKind::Lambda { captures, func } => self.emit_lambda_closure(captures, func),

      PerceusExprKind::ListLiteral { elem_ty, elements } => {
        let eff_ty = self.effective_type(expr);
        self.emit_list_literal(eff_ty.as_ref(), Some(elem_ty.as_ref()), elements)
      }

      PerceusExprKind::SetLiteral { elem_ty, elements } => {
        let eff_ty = self.effective_type(expr);
        self.emit_set_literal(eff_ty.as_ref(), Some(elem_ty.as_ref()), elements)
      }

      PerceusExprKind::MapLiteral { key_ty, val_ty, entries } => {
        let eff_ty = self.effective_type(expr);
        let borrowed: Vec<(&PerceusExpr, &PerceusExpr)> = entries.iter().map(|(k, v)| (k, v)).collect();
        self.emit_map_literal(eff_ty.as_ref(), key_ty.as_ref(), val_ty.as_ref(), &borrowed)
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
                let b_is_heap = (effective_ownership(binding.ownership, b_eff.as_ref()).is_heap_managed()
                  || v_layout.payloads[j].1.is_heap_managed())
                  && p_ty == ValType::I32;
                let local_key = binding.local();
                let b_wasm = self.bind_local_typed(local_key.clone(), p_ty, b_eff);
                self.emit(Instruction::LocalGet(scrut_ptr));
                self.emit_load_slot(EnumLayout::payload_offset(j), p_ty);
                self.emit(Instruction::LocalSet(b_wasm));
                if b_is_heap {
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

      PerceusExprKind::TypeValue(_) => {
        self.emit(Instruction::I32Const(0));
        Ok(())
      }

      PerceusExprKind::AnyBox { value, type_key, .. } => self.emit_any_box(value, type_key.as_ref()),

      PerceusExprKind::AnyDowncast {
        boxed,
        target_ty,
        type_key,
        ..
      } => {
        let eff_ty = self.effective_type(expr);
        self.emit_any_downcast(eff_ty.as_ref(), boxed, target_ty.as_ref(), type_key.as_ref())
      }

      PerceusExprKind::DynBox { value, trait_def } => self.emit_dyn_box(value, trait_def),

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
    let size_tag = compute_header_size_tag(total_bytes);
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

      // (select(total_bytes, LARGE_BLOCK_SIZE_TAG, total_bytes <u FREE_LIST_MAX_BYTES) << 16) | desc_id
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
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

  fn emit_lambda_closure(&mut self, captures: &[PerceusParam], func: &PerceusFn) -> Result<(), PerceusCodegenError> {
    let func_ptr = std::ptr::from_ref(func) as usize;
    let &lambda_idx = self
      .registry
      .lambda_by_ptr
      .get(&func_ptr)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "unregistered Lambda closure encountered during codegen"))?;
    let entry = &self.registry.lambdas[lambda_idx];
    let c_layout = &self.registry.closures[entry.closure_layout_idx];

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(c_layout.total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(c_layout.kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(entry.table_idx as i32));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(captures.len() as i32));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (i, cap) in captures.iter().enumerate() {
      let cap_wasm_idx = self.lookup_local(&cap.local())?;
      let cap_val_ty = c_layout.captures[i].0;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(cap_wasm_idx));
      self.emit_store_slot(ClosureLayout::capture_offset(i), cap_val_ty);
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  fn emit_call_dynamic(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    callee: &PerceusExpr,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let callee_eff = self.effective_type(callee);
    let fn_sig = callee_eff.resolve_to_fn();
    if let Some(sig) = &fn_sig
      && sig.rest_type.is_some()
    {
      return Err(PerceusCodegenError::new(
        self.owner,
        "variadic indirect function calls are not yet supported in Perceus RC WASM prototype backend",
      ));
    }

    self.emit_expr(callee)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let mut evaluated_args: Vec<(u32, ValType)> = Vec::with_capacity(args.len());
    for (i, arg) in args.iter().enumerate() {
      let arg_eff = self.effective_type(arg);
      let merged_arg = if let Some(sig) = &fn_sig
        && let Some(param_ty) = sig.arg_types.get(i)
      {
        merge_type_evidence(param_ty, &arg_eff)
      } else {
        arg_eff
      };
      let v_ty = wasm_val_type(merged_arg.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated_args.push((tmp, v_ty));
    }

    let ret_eff = if let Some(sig) = &fn_sig {
      merge_type_evidence(&Arc::new(expr_ty.clone()), &sig.return_type)
    } else {
      Arc::new(expr_ty.clone())
    };
    let ret_val_ty = wasm_val_type(ret_eff.as_ref());

    let mut sig_params = Vec::with_capacity(1 + evaluated_args.len());
    sig_params.push(ValType::I32);
    for &(_, v_ty) in &evaluated_args {
      sig_params.push(v_ty);
    }
    let type_index = self.intern_sig(sig_params, vec![ret_val_ty]);

    self.emit(Instruction::LocalGet(fn_tmp));
    for &(arg_tmp, _) in &evaluated_args {
      self.emit(Instruction::LocalGet(arg_tmp));
    }
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::CallIndirect {
      type_index,
      table_index: 0,
    });
    Ok(())
  }

  fn emit_list_map(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let raw_in_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let in_elem_ty = if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_in_elem, p0)
    } else {
      raw_in_elem
    };
    let in_val_ty = wasm_val_type(in_elem_ty.as_ref());
    let in_is_heap = classify_ownership(in_elem_ty.as_ref()).is_heap_managed();

    let raw_out_elem = extract_list_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let out_elem_ty = if let Some(sig) = &fn_sig {
      merge_type_evidence(&raw_out_elem, &sig.return_type)
    } else {
      raw_out_elem
    };
    let out_val_ty = wasm_val_type(out_elem_ty.as_ref());
    let out_is_heap = classify_ownership(out_elem_ty.as_ref()).is_heap_managed();
    let out_desc_id = if out_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, in_val_ty], vec![out_val_ty]);

    // When `xs.rc == 1`, map uniform 8-byte slots in place and update descriptor kind.
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let i_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let elem_tmp = self.alloc_local(in_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, in_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        // Transfer xs[i]'s 1 owned reference directly into `fn_tmp(elem_tmp)` without $rc_dup,
        // enabling in-place reuse inside `fn_tmp` when the element itself has rc == 1.
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        let mapped_tmp = self.alloc_local(out_val_ty);
        self.emit(Instruction::LocalSet(mapped_tmp));

        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(mapped_tmp));
        self.emit_store_slot(16, out_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // Update descriptor kind (`DESC_LIST_SCALAR` <-> `DESC_LIST_HEAP`) while preserving size_tag.
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Const(-65536));
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Const(out_desc_id & 0xFFFF));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      let total_bytes = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(total_bytes));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst_tmp));

      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(out_desc_id & 0xFFFF));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Store(mem_i32(12)));

      let i_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let elem_tmp = self.alloc_local(in_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, in_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if in_is_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        let mapped_tmp = self.alloc_local(out_val_ty);
        self.emit(Instruction::LocalSet(mapped_tmp));

        self.emit(Instruction::LocalGet(dst_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(mapped_tmp));
        self.emit_store_slot(16, out_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_list_filter(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_list_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_ty = if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_elem, p0)
    } else {
      raw_elem
    };
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, elem_val_ty], vec![ValType::I32]);

    // When `xs.rc == 1`, compact kept elements in place using a write cursor and `$rc_drop` rejected heap items.
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let i_tmp = self.alloc_local(ValType::I32);
      let out_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(out_len));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let elem_tmp = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });

        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(out_len));
        }
        self.emit(Instruction::Else);
        {
          if elem_is_heap {
            self.emit(Instruction::LocalGet(elem_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
        }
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

      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(out_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      let total_bytes = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(total_bytes));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst_tmp));

      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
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
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Store(mem_i32(12)));

      let i_tmp = self.alloc_local(ValType::I32);
      let out_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(out_len));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let elem_tmp = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });

        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          if elem_is_heap {
            self.emit(Instruction::LocalGet(elem_tmp));
            self.emit(Instruction::Call(FN_RC_DUP));
          }
          self.emit(Instruction::LocalGet(dst_tmp));
          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(out_len));
        }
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

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(out_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_list_foldl(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    init_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let init_eff = self.effective_type(init_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let raw_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_ty = if let Some(sig) = &fn_sig
      && let Some(p1) = sig.arg_types.get(1)
    {
      merge_type_evidence(&raw_elem, p1)
    } else {
      raw_elem
    };
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();

    let mut acc_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &init_eff);
    if let Some(sig) = &fn_sig {
      acc_ty = merge_type_evidence(&acc_ty, &sig.return_type);
      if let Some(p0) = sig.arg_types.first() {
        acc_ty = merge_type_evidence(&acc_ty, p0);
      }
    }
    let acc_val_ty = wasm_val_type(acc_ty.as_ref());

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(init_expr)?;
    let acc_tmp = self.alloc_local(acc_val_ty);
    self.emit(Instruction::LocalSet(acc_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, acc_val_ty, elem_val_ty], vec![acc_val_ty]);
    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let elem_tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));

      if elem_is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(acc_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      self.emit(Instruction::LocalSet(acc_tmp));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(acc_tmp));
    Ok(())
  }

  fn emit_set_find_index_with_depth(
    &mut self,
    set_local: u32,
    needle_local: u32,
    elem_ty: &CalcitTypeAnnotation,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(set_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let i_tmp = self.alloc_local(ValType::I32);
    let found_idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found_idx));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let cur_elem = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(set_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit_borrowed_equals(elem_ty, cur_elem, needle_local, depth)?;
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalSet(found_idx));
        self.emit(Instruction::Br(2));
      }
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

    self.emit(Instruction::LocalGet(found_idx));
    Ok(())
  }

  fn emit_set_literal(
    &mut self,
    set_ty: &CalcitTypeAnnotation,
    fallback_elem_ty: Option<&CalcitTypeAnnotation>,
    elements: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let mut elem_acc = extract_set_elem_type(set_ty)
      .or_else(|| fallback_elem_ty.map(|t| Arc::new(t.clone())))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let mut evaluated: Vec<(u32, ValType)> = Vec::with_capacity(elements.len());
    let mut any_elem_heap = false;
    for elem in elements {
      let elem_eff = self.effective_type(elem);
      elem_acc = merge_type_evidence(&elem_acc, &elem_eff);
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
      any_elem_heap || classify_ownership(elem_acc.as_ref()).is_heap_managed()
    } else {
      classify_ownership(elem_acc.as_ref()).is_heap_managed()
    };
    let desc_id = if is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };
    let cap = elements.len() as i32;
    let total_bytes = (16 + cap * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(cap));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (elem_tmp, v_ty) in evaluated {
      self.emit_set_find_index_with_depth(ptr, elem_tmp, elem_acc.as_ref(), 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      if is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::Else);
      {
        let cur_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(cur_len));

        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(cur_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit_store_slot(16, v_ty);

        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(cur_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store(mem_i32(8)));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  fn emit_set_contains(&mut self, set_expr: &PerceusExpr, elem_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let elem_eff = self.effective_type(elem_expr);
    let raw_elem = extract_set_elem_type(set_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let merged_elem = merge_type_evidence(&raw_elem, &elem_eff);
    let elem_val_ty = wasm_val_type(merged_elem.as_ref());
    let elem_is_heap = effective_ownership(elem_expr.ownership, merged_elem.as_ref()).is_heap_managed();

    self.emit_expr(set_expr)?;
    let set_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(set_tmp));

    self.emit_expr(elem_expr)?;
    let elem_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(elem_tmp));

    self.emit_set_find_index_with_depth(set_tmp, elem_tmp, merged_elem.as_ref(), 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if elem_is_heap {
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(set_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  fn emit_set_include_one(
    &mut self,
    set_local: u32,
    elem_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    self.emit_set_find_index_with_depth(set_local, elem_local, elem_ty, 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if elem_is_heap {
        self.emit(Instruction::LocalGet(elem_local));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(set_local));
    }
    self.emit(Instruction::Else);
    {
      let old_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(set_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_len));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(set_local));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
      self.emit(Instruction::LocalTee(dst_tmp));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(elem_local));
      self.emit_store_slot(16, elem_val_ty);
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let out_set = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(out_set));
    Ok(out_set)
  }

  fn emit_set_include(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    set_expr: &PerceusExpr,
    item_exprs: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let mut elem_acc = extract_set_elem_type(set_eff.as_ref())
      .or_else(|| extract_set_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    for item in item_exprs {
      let it_eff = self.effective_type(item);
      elem_acc = merge_type_evidence(&elem_acc, &it_eff);
    }
    let elem_val_ty = wasm_val_type(elem_acc.as_ref());

    self.emit_expr(set_expr)?;
    let mut set_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(set_tmp));

    let mut item_tmps = Vec::with_capacity(item_exprs.len());
    for item in item_exprs {
      self.emit_expr(item)?;
      let tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalSet(tmp));
      item_tmps.push(tmp);
    }

    for item_tmp in item_tmps {
      set_tmp = self.emit_set_include_one(set_tmp, item_tmp, elem_acc.as_ref())?;
    }

    self.emit(Instruction::LocalGet(set_tmp));
    Ok(())
  }

  fn emit_set_exclude(&mut self, set_expr: &PerceusExpr, item_exprs: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let mut elem_acc = extract_set_elem_type(set_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    for item in item_exprs {
      let it_eff = self.effective_type(item);
      elem_acc = merge_type_evidence(&elem_acc, &it_eff);
    }
    let elem_val_ty = wasm_val_type(elem_acc.as_ref());
    let elem_is_heap = classify_ownership(elem_acc.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    self.emit_expr(set_expr)?;
    let set_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(set_tmp));

    let mut item_tmps = Vec::with_capacity(item_exprs.len());
    for item in item_exprs {
      self.emit_expr(item)?;
      let tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalSet(tmp));
      item_tmps.push(tmp);
    }

    for item_tmp in item_tmps {
      let idx_tmp = self.alloc_local(ValType::I32);
      self.emit_set_find_index_with_depth(set_tmp, item_tmp, elem_acc.as_ref(), 0)?;
      self.emit(Instruction::LocalSet(idx_tmp));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(item_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(set_tmp));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(desc_id));
        self.emit(Instruction::Call(FN_SET_REMOVE_AT));
        self.emit(Instruction::LocalSet(set_tmp));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(set_tmp));
    Ok(())
  }

  fn emit_map_find_index_with_depth(
    &mut self,
    map_local: u32,
    key_local: u32,
    key_ty: &CalcitTypeAnnotation,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    let key_val_ty = wasm_val_type(key_ty);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let i_tmp = self.alloc_local(ValType::I32);
    let found_idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found_idx));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let cur_key = self.alloc_local(key_val_ty);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, key_val_ty);
      self.emit(Instruction::LocalSet(cur_key));

      self.emit_borrowed_equals(key_ty, cur_key, key_local, depth)?;
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalSet(found_idx));
        self.emit(Instruction::Br(2));
      }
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

    self.emit(Instruction::LocalGet(found_idx));
    Ok(())
  }

  fn emit_map_put_kv(
    &mut self,
    map_local: u32,
    key_local: u32,
    val_local: u32,
    key_ty: &CalcitTypeAnnotation,
    val_ty: &CalcitTypeAnnotation,
    count_reuse: bool,
  ) -> Result<u32, PerceusCodegenError> {
    let key_val_ty = wasm_val_type(key_ty);
    let val_val_ty = wasm_val_type(val_ty);
    let desc_id = map_desc_id(
      classify_ownership(key_ty).is_heap_managed(),
      classify_ownership(val_ty).is_heap_managed(),
    );

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_index_with_depth(map_local, key_local, key_ty, 0)?;
    self.emit(Instruction::LocalTee(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::I32Const(i32::from(count_reuse)));
      self.emit(Instruction::Call(FN_MAP_PREPARE_OVERWRITE));
      self.emit(Instruction::LocalSet(dst_tmp));

      let slot_base = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(slot_base));
      self.emit(Instruction::LocalGet(key_local));
      self.emit_store_slot(16, key_val_ty);

      self.emit(Instruction::LocalGet(slot_base));
      self.emit(Instruction::LocalGet(val_local));
      self.emit_store_slot(24, val_val_ty);

      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::Else);
    {
      let old_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_len));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::I32Const(i32::from(count_reuse)));
      self.emit(Instruction::Call(FN_MAP_PREPARE_INSERT));
      self.emit(Instruction::LocalSet(dst_tmp));

      let slot_base = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(slot_base));
      self.emit(Instruction::LocalGet(key_local));
      self.emit_store_slot(16, key_val_ty);

      self.emit(Instruction::LocalGet(slot_base));
      self.emit(Instruction::LocalGet(val_local));
      self.emit_store_slot(24, val_val_ty);

      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let out_map = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(out_map));
    Ok(out_map)
  }

  fn emit_map_literal(
    &mut self,
    map_ty: &CalcitTypeAnnotation,
    fallback_key_ty: &CalcitTypeAnnotation,
    fallback_val_ty: &CalcitTypeAnnotation,
    entries: &[(&PerceusExpr, &PerceusExpr)],
  ) -> Result<(), PerceusCodegenError> {
    let (mut k_acc, mut v_acc) =
      extract_map_kv_types(map_ty).unwrap_or_else(|| (Arc::new(fallback_key_ty.clone()), Arc::new(fallback_val_ty.clone())));
    k_acc = merge_type_evidence(&k_acc, &Arc::new(fallback_key_ty.clone()));
    v_acc = merge_type_evidence(&v_acc, &Arc::new(fallback_val_ty.clone()));
    for &(k_expr, v_expr) in entries {
      let k_eff = self.effective_type(k_expr);
      let v_eff = self.effective_type(v_expr);
      k_acc = merge_type_evidence(&k_acc, &k_eff);
      v_acc = merge_type_evidence(&v_acc, &v_eff);
    }

    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let v_val_ty = wasm_val_type(v_acc.as_ref());
    let mut evaluated: Vec<(u32, u32)> = Vec::with_capacity(entries.len());
    for &(k_expr, v_expr) in entries {
      self.emit_expr(k_expr)?;
      let k_tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit_expr(v_expr)?;
      let v_tmp = self.alloc_local(v_val_ty);
      self.emit(Instruction::LocalSet(v_tmp));

      evaluated.push((k_tmp, v_tmp));
    }

    let desc_id = map_desc_id(
      classify_ownership(k_acc.as_ref()).is_heap_managed(),
      classify_ownership(v_acc.as_ref()).is_heap_managed(),
    );
    let cap = entries.len() as i32;
    let total_bytes = (16 + cap * 16).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);

    let mut ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(cap));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (k_tmp, v_tmp) in evaluated {
      ptr = self.emit_map_put_kv(ptr, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), false)?;
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  fn emit_map_assoc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    kv_args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let (mut k_acc, mut v_acc) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    if let Some((ek, ev)) = extract_map_kv_types(expr_ty) {
      k_acc = merge_type_evidence(&k_acc, &ek);
      v_acc = merge_type_evidence(&v_acc, &ev);
    }
    for pair in kv_args.as_chunks::<2>().0 {
      let k_eff = self.effective_type(&pair[0]);
      let v_eff = self.effective_type(&pair[1]);
      k_acc = merge_type_evidence(&k_acc, &k_eff);
      v_acc = merge_type_evidence(&v_acc, &v_eff);
    }

    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let v_val_ty = wasm_val_type(v_acc.as_ref());

    self.emit_expr(map_expr)?;
    let mut map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let mut evaluated = Vec::with_capacity(kv_args.len() / 2);
    for pair in kv_args.as_chunks::<2>().0 {
      self.emit_expr(&pair[0])?;
      let k_tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit_expr(&pair[1])?;
      let v_tmp = self.alloc_local(v_val_ty);
      self.emit(Instruction::LocalSet(v_tmp));

      evaluated.push((k_tmp, v_tmp));
    }

    for (k_tmp, v_tmp) in evaluated {
      map_tmp = self.emit_map_put_kv(map_tmp, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), true)?;
    }

    self.emit(Instruction::LocalGet(map_tmp));
    Ok(())
  }

  fn emit_map_dissoc(&mut self, map_expr: &PerceusExpr, key_exprs: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let (mut k_acc, v_acc) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    for k_expr in key_exprs {
      let k_eff = self.effective_type(k_expr);
      k_acc = merge_type_evidence(&k_acc, &k_eff);
    }

    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let k_is_heap = classify_ownership(k_acc.as_ref()).is_heap_managed();
    let v_is_heap = classify_ownership(v_acc.as_ref()).is_heap_managed();
    let desc_id = map_desc_id(k_is_heap, v_is_heap);

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let mut k_tmps = Vec::with_capacity(key_exprs.len());
    for k_expr in key_exprs {
      self.emit_expr(k_expr)?;
      let tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(tmp));
      k_tmps.push(tmp);
    }

    for k_tmp in k_tmps {
      let idx_tmp = self.alloc_local(ValType::I32);
      self.emit_map_find_index_with_depth(map_tmp, k_tmp, k_acc.as_ref(), 0)?;
      self.emit(Instruction::LocalSet(idx_tmp));
      if k_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(desc_id));
        self.emit(Instruction::Call(FN_MAP_REMOVE_AT));
        self.emit(Instruction::LocalSet(map_tmp));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(map_tmp));
    Ok(())
  }

  fn emit_map_contains(&mut self, map_expr: &PerceusExpr, key_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let key_eff = self.effective_type(key_expr);
    let raw_k = extract_map_kv_types(map_eff.as_ref())
      .map(|(k, _)| k)
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let merged_k = merge_type_evidence(&raw_k, &key_eff);
    let k_val_ty = wasm_val_type(merged_k.as_ref());
    let k_is_heap = effective_ownership(key_expr.ownership, merged_k.as_ref()).is_heap_managed();

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    self.emit_expr(key_expr)?;
    let k_tmp = self.alloc_local(k_val_ty);
    self.emit(Instruction::LocalSet(k_tmp));

    self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if k_is_heap {
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  fn emit_map_get_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    key_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let key_eff = self.effective_type(key_expr);
    let (raw_k, raw_v) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let merged_k = merge_type_evidence(&raw_k, &key_eff);
    let k_val_ty = wasm_val_type(merged_k.as_ref());
    let k_is_heap = effective_ownership(key_expr.ownership, merged_k.as_ref()).is_heap_managed();

    let fallback_opt;
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![raw_v]));
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;
    let (val_val_ty, val_own) = opt_layout.variants[some_idx]
      .payloads
      .first()
      .copied()
      .unwrap_or((ValType::I32, RcOwnershipClass::HeapManaged));

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    self.emit_expr(key_expr)?;
    let k_tmp = self.alloc_local(k_val_ty);
    self.emit(Instruction::LocalSet(k_tmp));

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
    self.emit(Instruction::LocalTee(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if k_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      let val_tmp = self.alloc_local(val_val_ty);
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(24, val_val_ty);
      self.emit(Instruction::LocalSet(val_tmp));

      if val_own.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(map_tmp));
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
      self.emit_store_slot(EnumLayout::payload_offset(0), val_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      if k_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(map_tmp));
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

  fn emit_map_tag_get_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    tag_name: &str,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let raw_v = extract_map_kv_types(map_eff.as_ref())
      .map(|(_, v)| v)
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));

    let fallback_opt;
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![raw_v]));
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;
    let (val_val_ty, val_own) = opt_layout.variants[some_idx]
      .payloads
      .first()
      .copied()
      .unwrap_or((ValType::I32, RcOwnershipClass::HeapManaged));

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let tag_id = self.registry.tag_ids.get(tag_name).copied().unwrap_or(0);
    let k_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(tag_id));
    self.emit(Instruction::LocalSet(k_tmp));

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_index_with_depth(map_tmp, k_tmp, &CalcitTypeAnnotation::Tag, 0)?;
    self.emit(Instruction::LocalTee(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(val_val_ty);
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(24, val_val_ty);
      self.emit(Instruction::LocalSet(val_tmp));

      if val_own.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(map_tmp));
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
      self.emit_store_slot(EnumLayout::payload_offset(0), val_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(map_tmp));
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
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.emit_borrowed_equals(expanded.as_ref(), a_local, b_local, depth + 1);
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

    if let Some(elem_ty) = extract_set_elem_type(ty) {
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

            self.emit_set_find_index_with_depth(b_local, ea, elem_ty.as_ref(), depth + 1)?;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32LtS);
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

    if let Some((key_ty, val_ty)) = extract_map_kv_types(ty) {
      let key_val_ty = wasm_val_type(key_ty.as_ref());
      let val_val_ty = wasm_val_type(val_ty.as_ref());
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

            let entry_a = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(a_local));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(4));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(entry_a));

            let ka = self.alloc_local(key_val_ty);
            self.emit(Instruction::LocalGet(entry_a));
            self.emit_load_slot(16, key_val_ty);
            self.emit(Instruction::LocalSet(ka));

            let va = self.alloc_local(val_val_ty);
            self.emit(Instruction::LocalGet(entry_a));
            self.emit_load_slot(24, val_val_ty);
            self.emit(Instruction::LocalSet(va));

            let idx_b = self.alloc_local(ValType::I32);
            self.emit_map_find_index_with_depth(b_local, ka, key_ty.as_ref(), depth + 1)?;
            self.emit(Instruction::LocalTee(idx_b));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32LtS);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq_acc));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            let vb = self.alloc_local(val_val_ty);
            self.emit(Instruction::LocalGet(b_local));
            self.emit(Instruction::LocalGet(idx_b));
            self.emit(Instruction::I32Const(4));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit_load_slot(24, val_val_ty);
            self.emit(Instruction::LocalSet(vb));

            self.emit_borrowed_equals(val_ty.as_ref(), va, vb, depth + 1)?;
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

    if matches!(ty, CalcitTypeAnnotation::Any) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::Call(FN_ANY_EQ_BORROW));
      return Ok(());
    }

    if let CalcitTypeAnnotation::DynTrait(trait_def) = ty {
      let trait_key = self.registry.trait_canonical_key(trait_def);
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      {
        let vt_a = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(a_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(vt_a));
        self.emit(Instruction::LocalGet(b_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Else);
        {
          let mut open_ifs = 0usize;
          if let Some(info) = self.registry.dyn_traits.get(&trait_key) {
            for (vtable_id, vt_entry) in info.vtables.iter().enumerate() {
              self.emit(Instruction::LocalGet(vt_a));
              self.emit(Instruction::I32Const(vtable_id as i32));
              self.emit(Instruction::I32Eq);
              self.emit(Instruction::If(BlockType::Result(ValType::I32)));
              self.block_depth += 1;
              open_ifs += 1;
              let v_ty = wasm_val_type(vt_entry.concrete_ty.as_ref());
              let pa = self.alloc_local(v_ty);
              self.emit(Instruction::LocalGet(a_local));
              self.emit_load_slot(16, v_ty);
              self.emit(Instruction::LocalSet(pa));
              let pb = self.alloc_local(v_ty);
              self.emit(Instruction::LocalGet(b_local));
              self.emit_load_slot(16, v_ty);
              self.emit(Instruction::LocalSet(pb));
              self.emit_borrowed_equals(vt_entry.concrete_ty.as_ref(), pa, pb, depth + 1)?;
              self.emit(Instruction::Else);
            }
          }
          self.emit(Instruction::I32Const(0));
          for _ in 0..open_ifs {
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

    if matches!(ty, CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::Ref(_, _)) {
      self.emit(Instruction::LocalGet(a_local));
      self.emit(Instruction::LocalGet(b_local));
      self.emit(Instruction::I32Eq);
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
      CalcitProc::Foldl | CalcitProc::NativeListFoldl => {
        self.expect_arity("foldl", args, 3)?;
        self.emit_list_foldl(expr_ty, &args[0], &args[1], &args[2])
      }
      // Set primitives
      CalcitProc::Set => self.emit_set_literal(expr_ty, None, args),
      CalcitProc::NativeSetCount => {
        self.expect_arity("&set:count", args, 1)?;
        self.emit_list_count(&args[0])
      }
      CalcitProc::NativeSetEmpty => {
        self.expect_arity("&set:empty?", args, 1)?;
        self.emit_list_empty(&args[0])
      }
      CalcitProc::NativeSetIncludes => {
        self.expect_arity("&set:includes?", args, 2)?;
        self.emit_set_contains(&args[0], &args[1])
      }
      CalcitProc::NativeInclude => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&include` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_set_include(expr_ty, &args[0], &args[1..])
      }
      CalcitProc::NativeExclude => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&exclude` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_set_exclude(&args[0], &args[1..])
      }
      // Map primitives
      CalcitProc::NativeMap => {
        if !args.len().is_multiple_of(2) {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&{{}}` expects an even number of key/value arguments, got {}", args.len()),
          ));
        }
        let pairs: Vec<(&PerceusExpr, &PerceusExpr)> = args.as_chunks::<2>().0.iter().map(|p| (&p[0], &p[1])).collect();
        let (kt, vt) = extract_map_kv_types(expr_ty)
          .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
        self.emit_map_literal(expr_ty, kt.as_ref(), vt.as_ref(), &pairs)
      }
      CalcitProc::NativeMapCount => {
        self.expect_arity("&map:count", args, 1)?;
        self.emit_list_count(&args[0])
      }
      CalcitProc::NativeMapEmpty => {
        self.expect_arity("&map:empty?", args, 1)?;
        self.emit_list_empty(&args[0])
      }
      CalcitProc::NativeMapGet => {
        self.expect_arity("&map:get", args, 2)?;
        self.emit_map_get_optional(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeMapContains => {
        self.expect_arity("&map:contains?", args, 2)?;
        self.emit_map_contains(&args[0], &args[1])
      }
      CalcitProc::NativeMapAssoc => {
        if args.len() < 3 || args.len().is_multiple_of(2) {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&map:assoc` expects map plus key/value pairs, got {}", args.len()),
          ));
        }
        self.emit_map_assoc(expr_ty, &args[0], &args[1..])
      }
      CalcitProc::NativeMapDissoc => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`&map:dissoc` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_map_dissoc(&args[0], &args[1..])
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
      CalcitProc::MapQuestion => {
        self.expect_arity("map?", args, 1)?;
        self.emit_static_type_predicate(&args[0], extract_map_kv_types(args[0].ty.as_ref()).is_some())
      }
      CalcitProc::SetQuestion => {
        self.expect_arity("set?", args, 1)?;
        self.emit_static_type_predicate(&args[0], extract_set_elem_type(args[0].ty.as_ref()).is_some())
      }
      CalcitProc::FnQuestion => {
        self.expect_arity("fn?", args, 1)?;
        self.emit_static_type_predicate(&args[0], args[0].ty.resolve_to_fn().is_some())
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
      CalcitProc::Pow => {
        self.expect_arity("pow", args, 2)?;
        self.emit_expr(&args[0])?;
        self.emit_expr(&args[1])?;
        self.emit(Instruction::Call(FN_POW_F64));
        Ok(())
      }
      CalcitProc::IsInteger => {
        self.expect_arity("integer?", args, 1)?;
        self.emit_expr(&args[0])?;
        let n_tmp = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalTee(n_tmp));
        self.emit(Instruction::LocalGet(n_tmp));
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::F64Eq);
        Ok(())
      }
      CalcitProc::NativeStr => {
        self.expect_arity("&str", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_expr(&args[0])?;
        let v_ty = wasm_val_type(eff.as_ref());
        let tmp = self.alloc_local(v_ty);
        self.emit(Instruction::LocalSet(tmp));
        let s_tmp = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
        self.emit(Instruction::LocalGet(s_tmp));
        Ok(())
      }
      CalcitProc::TurnString => {
        self.expect_arity("&turn-string", args, 1)?;
        let eff = self.effective_type(&args[0]);
        self.emit_expr(&args[0])?;
        let v_ty = wasm_val_type(eff.as_ref());
        let tmp = self.alloc_local(v_ty);
        self.emit(Instruction::LocalSet(tmp));
        let s_tmp = self.emit_local_to_str(tmp, eff.as_ref(), false, false)?;
        self.emit(Instruction::LocalGet(s_tmp));
        Ok(())
      }
      CalcitProc::NativeStrSlice => self.emit_str_slice(args),
      CalcitProc::NativeStrRest => {
        self.expect_arity("&str:rest", args, 1)?;
        self.emit_str_rest(&args[0])
      }
      CalcitProc::NativeStrFirst => {
        self.expect_arity("&str:first", args, 1)?;
        self.emit_str_nth_or_first(expr_ty, &args[0], None)
      }
      CalcitProc::NativeStrNth => {
        self.expect_arity("&str:nth", args, 2)?;
        self.emit_str_nth_or_first(expr_ty, &args[0], Some(&args[1]))
      }
      CalcitProc::NativeStrContains => {
        self.expect_arity("&str:contains?", args, 2)?;
        self.emit_str_contains_index(&args[0], &args[1])
      }
      CalcitProc::NativeStrIncludes => {
        self.expect_arity("&str:includes?", args, 2)?;
        self.emit_str_includes(&args[0], &args[1])
      }
      CalcitProc::StartsWith => {
        self.expect_arity("starts-with?", args, 2)?;
        self.emit_str_affix(&args[0], &args[1], false)
      }
      CalcitProc::EndsWith => {
        self.expect_arity("ends-with?", args, 2)?;
        self.emit_str_affix(&args[0], &args[1], true)
      }
      CalcitProc::NativeStrFindIndex => {
        self.expect_arity("&str:find-index", args, 2)?;
        self.emit_str_find_index(&args[0], &args[1])
      }
      CalcitProc::NativeStrReplace => {
        self.expect_arity("&str:replace", args, 3)?;
        self.emit_str_replace(&args[0], &args[1], &args[2])
      }
      CalcitProc::Trim => self.emit_str_trim(args),
      CalcitProc::NativeStrCompare => {
        self.expect_arity("&str:compare", args, 2)?;
        self.emit_str_compare(&args[0], &args[1])
      }
      CalcitProc::NativeListAssoc => {
        self.expect_arity("&list:assoc", args, 3)?;
        self.emit_list_assoc(expr_ty, &args[0], &args[1], &args[2])
      }
      CalcitProc::NativeListDissoc => {
        self.expect_arity("&list:dissoc", args, 2)?;
        self.emit_list_dissoc(&args[0], &args[1])
      }
      CalcitProc::NativeListSlice => self.emit_list_slice(args),
      CalcitProc::NativeListConcat => self.emit_list_concat(expr_ty, args),
      CalcitProc::NativeListReverse => {
        self.expect_arity("&list:reverse", args, 1)?;
        self.emit_list_reverse(&args[0])
      }
      CalcitProc::NativeListContains => {
        self.expect_arity("&list:contains?", args, 2)?;
        self.emit_list_contains_index(&args[0], &args[1])
      }
      CalcitProc::NativeListIncludes => {
        self.expect_arity("&list:includes?", args, 2)?;
        self.emit_list_includes(&args[0], &args[1])
      }
      CalcitProc::NativeUnion => {
        self.expect_arity("&union", args, 2)?;
        self.emit_set_union(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeDifference => {
        self.expect_arity("&difference", args, 2)?;
        self.emit_set_difference(&args[0], &args[1])
      }
      CalcitProc::NativeSetIntersection => {
        self.expect_arity("&set:intersection", args, 2)?;
        self.emit_set_intersection(expr_ty, &args[0], &args[1])
      }
      CalcitProc::NativeMerge => {
        self.expect_arity("&merge", args, 2)?;
        self.emit_map_merge(expr_ty, &args[0], &args[1])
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
    trait_hint: Option<&CalcitTrait>,
    receiver: &PerceusExpr,
    method: &str,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let clean_method = method.trim_start_matches('.').trim_start_matches(':');
    let recv_eff = self.effective_type(receiver);
    let recv_ty = recv_eff.as_ref();

    if let CalcitTypeAnnotation::DynTrait(recv_trait) = recv_ty {
      let trait_key = self.registry.trait_canonical_key(recv_trait);
      let slots = self.registry.trait_method_slots(recv_trait);
      let (slot_idx, slot) = slots
        .iter()
        .enumerate()
        .find(|(_, s)| s.method_name == clean_method)
        .ok_or_else(|| {
          PerceusCodegenError::new(
            self.owner,
            format!("trait `{trait_key}` has no object-safe method `.{clean_method}`"),
          )
        })?;
      let method_sig = &slot.method_sig;
      if args.len() + 1 != method_sig.arg_types.len() {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!(
            "dyn trait method `.{clean_method}` expects {} arguments (excluding receiver), got {}",
            method_sig.arg_types.len().saturating_sub(1),
            args.len()
          ),
        ));
      }
      let Some(info) = self.registry.dyn_traits.get(&trait_key) else {
        self.emit_expr(receiver)?;
        self.emit(Instruction::Call(FN_RC_DROP));
        for arg in args {
          self.emit_expr(arg)?;
          if arg.ownership.is_heap_managed() {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        return Ok(());
      };
      if info.vtables.is_empty() {
        self.emit_expr(receiver)?;
        self.emit(Instruction::Call(FN_RC_DROP));
        for arg in args {
          self.emit_expr(arg)?;
          if arg.ownership.is_heap_managed() {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::Unreachable);
        return Ok(());
      }

      let mut sig_params = Vec::with_capacity(method_sig.arg_types.len());
      sig_params.push(ValType::I32);
      for arg_ty in method_sig.arg_types.iter().skip(1) {
        sig_params.push(wasm_val_type(arg_ty.as_ref()));
      }
      let ret_val_ty = wasm_val_type(method_sig.return_type.as_ref());
      let sig_idx = self.intern_sig(sig_params, vec![ret_val_ty]);

      self.emit_expr(receiver)?;
      let dyn_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(dyn_tmp));

      let mut arg_tmps = Vec::with_capacity(args.len());
      for (i, arg) in args.iter().enumerate() {
        let a_ty = wasm_val_type(method_sig.arg_types[i + 1].as_ref());
        self.emit_expr(arg)?;
        let tmp = self.alloc_local(a_ty);
        self.emit(Instruction::LocalSet(tmp));
        arg_tmps.push(tmp);
      }

      self.emit(Instruction::LocalGet(dyn_tmp));
      for tmp in arg_tmps {
        self.emit(Instruction::LocalGet(tmp));
      }
      self.emit(Instruction::LocalGet(dyn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      if info.methods.len() > 1 {
        self.emit(Instruction::I32Const(info.methods.len() as i32));
        self.emit(Instruction::I32Mul);
      }
      let base_plus_slot = (info.table_base as i32) + (slot_idx as i32);
      if base_plus_slot != 0 {
        self.emit(Instruction::I32Const(base_plus_slot));
        self.emit(Instruction::I32Add);
      }
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      return Ok(());
    }

    let trait_hint_key = trait_hint.map(|t| self.registry.trait_canonical_key(t));
    if let Some(target) = self
      .registry
      .lookup_impl_method_target(recv_ty, trait_hint_key.as_deref(), clean_method)
    {
      let info = match target {
        ImplMethodTarget::ImplFn(idx) => self.impl_fns.get(*idx),
        ImplMethodTarget::UserFn(ns, def) => self.user_fns.get(&(ns.clone(), def.clone())),
      }
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unresolved impl method `.{clean_method}`")))?;
      if args.len() + 1 != info.param_types.len() {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!(
            "method `.{clean_method}` expects {} arguments (excluding receiver), got {}",
            info.param_types.len().saturating_sub(1),
            args.len()
          ),
        ));
      }
      self.emit_expr(receiver)?;
      for arg in args {
        self.emit_expr(arg)?;
      }
      self.emit(Instruction::Call(info.func_idx));
      return Ok(());
    }

    if clean_method == "to-string"
      && args.is_empty()
      && matches!(
        recv_ty,
        CalcitTypeAnnotation::String
          | CalcitTypeAnnotation::Number
          | CalcitTypeAnnotation::Numeric(_)
          | CalcitTypeAnnotation::Bool
          | CalcitTypeAnnotation::Tag
      )
    {
      self.emit_expr(receiver)?;
      let v_ty = wasm_val_type(recv_ty);
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      let s_tmp = self.emit_local_to_str(tmp, recv_ty, false, false)?;
      self.emit(Instruction::LocalGet(s_tmp));
      return Ok(());
    }

    let method = clean_method;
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
        "len" | "count" => {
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
        "map" => {
          self.expect_arity(".map", args, 1)?;
          self.emit_list_map(expr_ty, receiver, &args[0])
        }
        "filter" => {
          self.expect_arity(".filter", args, 1)?;
          self.emit_list_filter(expr_ty, receiver, &args[0])
        }
        "foldl" | "reduce" => {
          self.expect_arity(".foldl", args, 2)?;
          self.emit_list_foldl(expr_ty, receiver, &args[0], &args[1])
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported List method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if extract_set_elem_type(recv_ty).is_some() {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "includes?" | "contains?" => {
          self.expect_arity(".includes?", args, 1)?;
          self.emit_set_contains(receiver, &args[0])
        }
        "include" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.include` requires at least 1 argument"));
          }
          self.emit_set_include(expr_ty, receiver, args)
        }
        "exclude" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.exclude` requires at least 1 argument"));
          }
          self.emit_set_exclude(receiver, args)
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Set method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if let Some((map_k, _)) = extract_map_kv_types(recv_ty) {
      return match method {
        "len" | "count" => {
          self.expect_arity(".len", args, 0)?;
          self.emit_list_count(receiver)
        }
        "empty?" => {
          self.expect_arity(".empty?", args, 0)?;
          self.emit_list_empty(receiver)
        }
        "get" => {
          self.expect_arity(".get", args, 1)?;
          self.emit_map_get_optional(expr_ty, receiver, &args[0])
        }
        "contains-key?" | "contains?" => {
          self.expect_arity(".contains-key?", args, 1)?;
          self.emit_map_contains(receiver, &args[0])
        }
        "assoc" => {
          if args.len() < 2 || !args.len().is_multiple_of(2) {
            return Err(PerceusCodegenError::new(
              self.owner,
              format!("`.assoc` on Map expects key/value pairs, got {} argument(s)", args.len()),
            ));
          }
          self.emit_map_assoc(expr_ty, receiver, args)
        }
        "dissoc" => {
          if args.is_empty() {
            return Err(PerceusCodegenError::new(self.owner, "`.dissoc` on Map requires at least 1 key"));
          }
          self.emit_map_dissoc(receiver, args)
        }
        _ if args.is_empty() && matches!(map_k.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Never) => {
          self.emit_map_tag_get_optional(expr_ty, receiver, method)
        }
        _ => Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported Map method `.{method}` in Perceus RC WASM prototype backend"),
        )),
      };
    }

    if recv_ty.resolve_to_fn().is_some() && method == "call" {
      return self.emit_call_dynamic(expr_ty, receiver, args);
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
        } else if extract_list_elem_type(recv_ty).is_some()
          || extract_set_elem_type(recv_ty).is_some()
          || extract_map_kv_types(recv_ty).is_some()
        {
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
        } else if extract_list_elem_type(recv_ty).is_some()
          || extract_set_elem_type(recv_ty).is_some()
          || extract_map_kv_types(recv_ty).is_some()
        {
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
      "nth" => {
        self.expect_arity("nth", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_nth_optional(expr_ty, &args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_nth_or_first(expr_ty, &args[0], Some(&args[1]))
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `nth` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "get" => {
        self.expect_arity("get", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_get_optional(expr_ty, &args[0], &args[1])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_nth_optional(expr_ty, &args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_nth_or_first(expr_ty, &args[0], Some(&args[1]))
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `get` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "assoc" => {
        if args.len() < 3 || args.len().is_multiple_of(2) {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`assoc` expects receiver plus key/value pairs, got {}", args.len()),
          ));
        }
        let recv_eff = self.effective_type(&args[0]);
        if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_assoc(expr_ty, &args[0], &args[1..])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() && args.len() == 3 {
          self.emit_list_assoc(expr_ty, &args[0], &args[1], &args[2])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `assoc` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "dissoc" => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`dissoc` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        let recv_eff = self.effective_type(&args[0]);
        if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_dissoc(&args[0], &args[1..])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() && args.len() == 2 {
          self.emit_list_dissoc(&args[0], &args[1])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `dissoc` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "contains?" => {
        self.expect_arity("contains?", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_map_kv_types(recv_eff.as_ref()).is_some() {
          self.emit_map_contains(&args[0], &args[1])
        } else if extract_set_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_set_contains(&args[0], &args[1])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_contains_index(&args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_contains_index(&args[0], &args[1])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `contains?` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "includes?" => {
        self.expect_arity("includes?", args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_set_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_set_contains(&args[0], &args[1])
        } else if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_includes(&args[0], &args[1])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_includes(&args[0], &args[1])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `includes?` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "include" => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`include` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_set_include(expr_ty, &args[0], &args[1..])
      }
      "exclude" => {
        if args.len() < 2 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`exclude` expects at least 2 arguments, got {}", args.len()),
          ));
        }
        self.emit_set_exclude(&args[0], &args[1..])
      }
      "map" | "&list:map" => {
        self.expect_arity(name, args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_map(expr_ty, &args[0], &args[1])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `{name}` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "filter" | "&list:filter" => {
        self.expect_arity(name, args, 2)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_filter(expr_ty, &args[0], &args[1])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `{name}` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "reduce" | "foldl" => {
        self.expect_arity(name, args, 3)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_foldl(expr_ty, &args[0], &args[1], &args[2])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `{name}` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "&fn:call" => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(self.owner, "`&fn:call` requires a function argument"));
        }
        self.emit_call_dynamic(expr_ty, &args[0], &args[1..])
      }
      "first" => {
        self.expect_arity("first", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_edge_optional(expr_ty, &args[0], false)
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_nth_or_first(expr_ty, &args[0], None)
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
      "rest" => {
        self.expect_arity("rest", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_rest(expr_ty, &args[0])
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_rest(&args[0])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `rest` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "reverse" => {
        self.expect_arity("reverse", args, 1)?;
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_reverse(&args[0])
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `reverse` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "slice" => {
        if args.len() < 2 || args.len() > 3 {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`slice` expects 2 or 3 arguments, got {}", args.len()),
          ));
        }
        let recv_eff = self.effective_type(&args[0]);
        if extract_list_elem_type(recv_eff.as_ref()).is_some() {
          self.emit_list_slice(args)
        } else if matches!(recv_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_slice(args)
        } else {
          Err(PerceusCodegenError::new(
            self.owner,
            format!("unsupported `slice` receiver type `{recv_eff:?}` in Perceus RC WASM prototype backend"),
          ))
        }
      }
      "subs" => self.emit_str_slice(args),
      "replace" => {
        self.expect_arity("replace", args, 3)?;
        self.emit_str_replace(&args[0], &args[1], &args[2])
      }
      "trim" => self.emit_str_trim(args),
      "starts-with?" => {
        self.expect_arity("starts-with?", args, 2)?;
        self.emit_str_affix(&args[0], &args[1], false)
      }
      "ends-with?" => {
        self.expect_arity("ends-with?", args, 2)?;
        self.emit_str_affix(&args[0], &args[1], true)
      }
      "concat" => {
        if args.is_empty() {
          return self.emit_list_literal(expr_ty, None, &[]);
        }
        let first_eff = self.effective_type(&args[0]);
        if matches!(first_eff.as_ref(), CalcitTypeAnnotation::String) {
          self.emit_str_variadic(args)
        } else {
          self.emit_list_concat(expr_ty, args)
        }
      }
      "union" => {
        if args.is_empty() {
          return self.emit_set_literal(expr_ty, None, &[]);
        }
        let borrowed: Vec<&PerceusExpr> = args.iter().collect();
        self.emit_set_variadic_op(expr_ty, &borrowed, SetBinOp::Union)
      }
      "difference" => {
        if args.is_empty() {
          return self.emit_set_literal(expr_ty, None, &[]);
        }
        let borrowed: Vec<&PerceusExpr> = args.iter().collect();
        self.emit_set_variadic_op(expr_ty, &borrowed, SetBinOp::Difference)
      }
      "intersection" => {
        if args.is_empty() {
          return self.emit_set_literal(expr_ty, None, &[]);
        }
        let borrowed: Vec<&PerceusExpr> = args.iter().collect();
        self.emit_set_variadic_op(expr_ty, &borrowed, SetBinOp::Intersection)
      }
      "merge" => {
        if args.is_empty() {
          return self.emit_map_literal(expr_ty, &CalcitTypeAnnotation::Never, &CalcitTypeAnnotation::Never, &[]);
        }
        let borrowed: Vec<&PerceusExpr> = args.iter().collect();
        self.emit_map_variadic_merge(expr_ty, &borrowed)
      }
      "str" => self.emit_str_variadic(args),
      "to-string" => {
        self.expect_arity("to-string", args, 1)?;
        self.emit_call_proc(expr_ty, CalcitProc::TurnString, args)
      }
      "pow" => self.emit_call_proc(expr_ty, CalcitProc::Pow, args),
      "integer?" => self.emit_call_proc(expr_ty, CalcitProc::IsInteger, args),
      "println" | "echo" | "eprintln" => self.emit_wasi_stdio_line(name, args),
      "option:some?" | "option:none?" | "option:unwrap" | "option:unwrap-or" | "result:ok?" | "result:err?" | "result:unwrap"
      | "result:unwrap-or" => {
        if args.is_empty() {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("`calcit.core/{name}` requires a receiver argument"),
          ));
        }
        let method = name.split_once(':').map(|(_, m)| m).unwrap_or(name);
        self.emit_call_method(expr_ty, None, &args[0], method, &args[1..])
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

  fn emit_any_box(&mut self, value: &PerceusExpr, precomputed_key: &str) -> Result<(), PerceusCodegenError> {
    let val_eff = self.effective_type(value);
    let type_tag_id = self
      .registry
      .lookup_any_type_id(val_eff.as_ref(), precomputed_key)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("cannot assign deterministic `Any` type tag for `{val_eff:?}`")))?;
    let val_ty = wasm_val_type(val_eff.as_ref());
    let is_heap = classify_ownership(val_eff.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(value)?;
    let val_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(ANY_KIND_AND_SIZE));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(type_tag_id));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(i32::from(is_heap)));
    self.emit(Instruction::I32Store(mem_i32(12)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, val_ty);

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  fn emit_any_downcast(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    boxed: &PerceusExpr,
    target_ty: &CalcitTypeAnnotation,
    precomputed_key: &str,
  ) -> Result<(), PerceusCodegenError> {
    let norm_target = unwrap_schema_alias(target_ty).unwrap_or_else(|| Arc::new(target_ty.clone()));
    let expected_tag_id = self
      .registry
      .lookup_any_type_id(norm_target.as_ref(), precomputed_key)
      .ok_or_else(|| {
        PerceusCodegenError::new(
          self.owner,
          format!("cannot assign deterministic `Any` downcast type tag for `{norm_target:?}`"),
        )
      })?;
    let target_val_ty = wasm_val_type(norm_target.as_ref());
    let target_is_heap = classify_ownership(norm_target.as_ref()).is_heap_managed() && target_val_ty == ValType::I32;

    let fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![norm_target]));
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;

    self.emit_expr(boxed)?;
    let box_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(box_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(expected_tag_id));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let payload_tmp = self.alloc_local(target_val_ty);
      self.emit(Instruction::LocalGet(box_tmp));
      self.emit_load_slot(16, target_val_ty);
      self.emit(Instruction::LocalSet(payload_tmp));
      if target_is_heap {
        self.emit(Instruction::LocalGet(payload_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(box_tmp));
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
      self.emit(Instruction::LocalGet(payload_tmp));
      self.emit_store_slot(EnumLayout::payload_offset(0), target_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(box_tmp));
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

  fn emit_dyn_box(&mut self, value: &PerceusExpr, trait_def: &Arc<CalcitTrait>) -> Result<(), PerceusCodegenError> {
    let val_eff = self.effective_type(value);
    if let CalcitTypeAnnotation::DynTrait(inner_trait) = val_eff.as_ref()
      && self.registry.trait_canonical_key(inner_trait) == self.registry.trait_canonical_key(trait_def)
    {
      return self.emit_expr(value);
    }
    let vtable_id = self.registry.lookup_dyn_vtable_id(trait_def, val_eff.as_ref()).ok_or_else(|| {
      PerceusCodegenError::new(
        self.owner,
        format!(
          "cannot resolve `dyn {}` vtable for concrete type `{val_eff:?}`",
          self.registry.trait_canonical_key(trait_def)
        ),
      )
    })?;
    let val_ty = wasm_val_type(val_eff.as_ref());
    let inner_is_heap = classify_ownership(val_eff.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(value)?;
    let val_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(BOXED_EXISTENTIAL_BYTES));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(DYN_TRAIT_KIND_AND_SIZE));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(vtable_id as i32));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(i32::from(inner_is_heap)));
    self.emit(Instruction::I32Store(mem_i32(12)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, val_ty);

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  fn emit_local_to_str(
    &mut self,
    val_local: u32,
    ty: &CalcitTypeAnnotation,
    tag_with_colon: bool,
    allow_nil_and_unit: bool,
  ) -> Result<u32, PerceusCodegenError> {
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.emit_local_to_str(val_local, expanded.as_ref(), tag_with_colon, allow_nil_and_unit);
    }
    if let CalcitTypeAnnotation::TypeSlot(slot) = ty
      && let Some(resolved) = resolve_type_slot(slot.as_ref())
    {
      return self.emit_local_to_str(val_local, resolved.as_ref(), tag_with_colon, allow_nil_and_unit);
    }

    match ty {
      CalcitTypeAnnotation::String => Ok(val_local),
      CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::Call(FN_F64_TO_STR));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Bool => {
        let (t_addr, t_len) = self.registry.lookup_string(b"true");
        let (f_addr, f_len) = self.registry.lookup_string(b"false");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(t_addr));
        self.emit(Instruction::I32Const(t_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(f_addr));
        self.emit(Instruction::I32Const(f_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Tag => {
        let out = self.alloc_local(ValType::I32);
        let mut open_ifs = 0usize;
        for (name, &id) in &self.registry.tag_ids {
          let rendered = if tag_with_colon { format!(":{name}") } else { name.clone() };
          let (addr, len) = self.registry.lookup_string(rendered.as_bytes());
          self.emit(Instruction::LocalGet(val_local));
          self.emit(Instruction::I32Const(id));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          open_ifs += 1;
          self.emit(Instruction::I32Const(addr));
          self.emit(Instruction::I32Const(len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          self.emit(Instruction::Else);
        }
        let (e_addr, e_len) = self.registry.lookup_string(b"");
        self.emit(Instruction::I32Const(e_addr));
        self.emit(Instruction::I32Const(e_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        for _ in 0..open_ifs {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Nil if allow_nil_and_unit => {
        let (addr, len) = self.registry.lookup_string(b"");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Unit if allow_nil_and_unit => {
        let (addr, len) = self.registry.lookup_string(b"&unit");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      _ => Err(PerceusCodegenError::new(
        self.owner,
        format!("cannot format type `{ty:?}` to string in Perceus RC WASM backend"),
      )),
    }
  }

  fn emit_str_variadic(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() {
      let (addr, len) = self.registry.lookup_string(b"");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
      return Ok(());
    }
    let mut evaluated = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      let v_ty = wasm_val_type(eff.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, eff));
    }
    let mut acc_str: Option<u32> = None;
    for (tmp, eff) in evaluated {
      let part = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
      acc_str = Some(if let Some(prev) = acc_str {
        let next = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(prev));
        self.emit(Instruction::LocalGet(part));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(next));
        next
      } else {
        part
      });
    }
    self.emit(Instruction::LocalGet(acc_str.expect("non-empty args")));
    Ok(())
  }

  fn emit_wasi_stdio_line(&mut self, name: &str, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if !self.wasi {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!(
          "`{name}` requires WASI stdio (`calcit <snapshot> wasi --perceus`) and is not available in freestanding `calcit wasm --perceus`"
        ),
      ));
    }
    let fd = if name == "eprintln" { 2 } else { 1 };
    let mut evaluated = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      let v_ty = wasm_val_type(eff.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, eff));
    }
    let (sp_addr, sp_len) = self.registry.lookup_string(b" ");
    for (idx, (tmp, eff)) in evaluated.into_iter().enumerate() {
      if idx > 0 {
        self.emit(Instruction::I32Const(fd));
        self.emit(Instruction::I32Const(sp_addr));
        self.emit(Instruction::I32Const(sp_len));
        self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
      }
      let str_local = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
      self.emit(Instruction::I32Const(fd));
      self.emit(Instruction::LocalGet(str_local));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(str_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
      self.emit(Instruction::LocalGet(str_local));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    let (nl_addr, nl_len) = self.registry.lookup_string(b"\n");
    self.emit(Instruction::I32Const(fd));
    self.emit(Instruction::I32Const(nl_addr));
    self.emit(Instruction::I32Const(nl_len));
    self.emit(Instruction::Call(FN_WASI_WRITE_ALL));
    self.emit(Instruction::I32Const(0));
    Ok(())
  }

  fn emit_alloc_str_of_len(&mut self, byte_len_local: u32) -> u32 {
    let aligned = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(19));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Const(-8));
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalSet(aligned));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(DESC_STRING & 0xFFFF));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));
    dst
  }

  fn emit_str_copy_range(&mut self, s_local: u32, start_byte: u32, slice_len: u32) -> u32 {
    let dst = self.emit_alloc_str_of_len(slice_len);
    self.emit(Instruction::LocalGet(slice_len));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(s_local));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(start_byte));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(slice_len));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    dst
  }

  fn emit_str_slice(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 || args.len() > 3 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&str:slice` expects 2 or 3 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(&args[1])?;
    self.emit(Instruction::I32TruncSatF64S);
    let from_char = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(from_char));

    let end_byte = self.alloc_local(ValType::I32);
    if args.len() == 3 {
      self.emit_expr(&args[2])?;
      self.emit(Instruction::I32TruncSatF64S);
      let to_char = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(to_char));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::LocalGet(to_char));
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalSet(end_byte));
    } else {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(end_byte));
    }

    let start_byte = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::LocalGet(from_char));
    self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
    self.emit(Instruction::LocalSet(start_byte));

    let slice_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(end_byte));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalGet(end_byte));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(slice_len));

    let dst = self.emit_str_copy_range(s_tmp, start_byte, slice_len);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  fn emit_str_rest(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let start_byte = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
    self.emit(Instruction::LocalSet(start_byte));

    let slice_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(slice_len));

    let dst = self.emit_str_copy_range(s_tmp, start_byte, slice_len);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  fn emit_str_nth_or_first(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
    idx_expr: Option<&PerceusExpr>,
  ) -> Result<(), PerceusCodegenError> {
    let fallback_opt = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    );
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;

    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let idx_tmp = self.alloc_local(ValType::I32);
    if let Some(ie) = idx_expr {
      self.emit_expr(ie)?;
      let f_tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalTee(f_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::I32TruncSatF64S);
      self.emit(Instruction::Else);
      self.emit(Instruction::I32Const(-1));
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::LocalSet(idx_tmp));
    } else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx_tmp));
    }

    let b0 = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalTee(b0));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32LtU);
    }
    self.emit(Instruction::Else);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ch_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(ch_len));

      let ch_ptr = self.emit_str_copy_range(s_tmp, b0, ch_len);
      self.emit(Instruction::LocalGet(s_tmp));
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
      self.emit(Instruction::LocalGet(ch_ptr));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(s_tmp));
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

  fn emit_str_contains_index(&mut self, s_expr: &PerceusExpr, idx_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
    let len_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(len_f64));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(idx_f64));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::LocalGet(len_f64));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);
    Ok(())
  }

  /// Borrowed UTF-8 byte search of `pat_local` in `s_local` starting at `from_local`.
  /// Pushes matching byte index (`>= 0`) or `-1`.
  fn emit_str_find_byte_offset_from(&mut self, s_local: u32, pat_local: u32, from_local: u32) -> u32 {
    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let p_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(pat_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(p_len));

    let found = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found));

    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(from_local));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(from_local));
      self.emit(Instruction::LocalSet(found));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(p_len));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let limit = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(limit));

        let pos = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(from_local));
        self.emit(Instruction::LocalSet(pos));

        let j = self.alloc_local(ValType::I32);
        let ok = self.alloc_local(ValType::I32);

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(pos));
          self.emit(Instruction::LocalGet(limit));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(ok));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::LocalGet(p_len));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            self.emit(Instruction::LocalGet(s_local));
            self.emit(Instruction::LocalGet(pos));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));

            self.emit(Instruction::LocalGet(pat_local));
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));

            self.emit(Instruction::I32Ne);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(ok));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(j));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(ok));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(pos));
          self.emit(Instruction::LocalSet(found));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(pos));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(pos));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    found
  }

  fn emit_str_includes(&mut self, s_expr: &PerceusExpr, pat_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let found = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, zero);

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(found));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    Ok(())
  }

  fn emit_str_affix(&mut self, s_expr: &PerceusExpr, pat_expr: &PerceusExpr, suffix: bool) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let p_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(p_len));

    let ok = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(ok));

    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32LeU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      let start = self.alloc_local(ValType::I32);
      if suffix {
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
      } else {
        self.emit(Instruction::I32Const(0));
      }
      self.emit(Instruction::LocalSet(start));

      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(ok));

      let j = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(j));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::LocalGet(p_tmp));
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::Br(2));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(ok));
    Ok(())
  }

  fn emit_str_find_index(&mut self, s_expr: &PerceusExpr, pat_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let byte_off = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, zero);

    self.emit(Instruction::LocalGet(byte_off));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32LtS);
    self.emit(Instruction::If(BlockType::Result(ValType::F64)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
    }
    self.emit(Instruction::Else);
    {
      // Count UTF-8 leading bytes in s_tmp[0..byte_off]
      let i_tmp = self.alloc_local(ValType::I32);
      let chars = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(chars));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(byte_off));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::I32Const(0xC0));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::LocalGet(chars));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(chars));

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(chars));
      self.emit(Instruction::F64ConvertI32U);
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_alloc_uninit_string(&mut self, byte_len_local: u32) -> u32 {
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(i32::MAX - 20));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let total_bytes = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(12 + 7));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Const(-8));
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalTee(total_bytes));
    self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalTee(total_bytes));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(DESC_STRING));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));
    dst
  }

  fn emit_str_replace(
    &mut self,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
    rep_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    self.emit_expr(rep_expr)?;
    let r_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(r_tmp));

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let p_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(p_len));

    let r_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(r_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(r_len));

    let result = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      // Empty pattern: interleave `r_tmp` around every UTF-8 scalar in a single pre-sized buffer.
      let char_count = self.alloc_local(ValType::I32);
      let b_off = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(char_count));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(b_off));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::I32Const(0xC0));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::LocalGet(char_count));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(char_count));

        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(b_off));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      let out_len_i64 = self.alloc_local(ValType::I64);
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::LocalGet(char_count));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64Const(1));
      self.emit(Instruction::I64Add);
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64Mul);
      self.emit(Instruction::I64Add);
      self.emit(Instruction::LocalTee(out_len_i64));
      self.emit(Instruction::I64Const((i32::MAX - 20) as i64));
      self.emit(Instruction::I64GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let out_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(out_len_i64));
      self.emit(Instruction::I32WrapI64);
      self.emit(Instruction::LocalSet(out_len));

      let dst = self.emit_alloc_uninit_string(out_len);
      let write_pos = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::LocalSet(write_pos));

      let b0 = self.alloc_local(ValType::I32);
      let step = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(b_off));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::LocalTee(b0));
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0xE0));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0xF0));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(step));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(b_off));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalSet(result));
    }
    self.emit(Instruction::Else);
    {
      // Pass 1: count non-overlapping matches of `p_tmp` in `s_tmp`.
      let match_count = self.alloc_local(ValType::I32);
      let cur = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(match_count));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(cur));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        let hit = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, cur);
        self.emit(Instruction::LocalGet(hit));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::I32LtS);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(match_count));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(match_count));

        self.emit(Instruction::LocalGet(hit));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(cur));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(match_count));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // Zero matches: return owned `s_tmp` directly with zero allocations.
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalSet(result));
      }
      self.emit(Instruction::Else);
      {
        // Pass 2: allocate single exact-sized output buffer and copy chunks linearly.
        let out_len_i64 = self.alloc_local(ValType::I64);
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(match_count));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::I64Sub);
        self.emit(Instruction::I64Mul);
        self.emit(Instruction::I64Add);
        self.emit(Instruction::LocalTee(out_len_i64));
        self.emit(Instruction::I64Const((i32::MAX - 20) as i64));
        self.emit(Instruction::I64GtU);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;

        let out_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(out_len_i64));
        self.emit(Instruction::I32WrapI64);
        self.emit(Instruction::LocalSet(out_len));

        let dst = self.emit_alloc_uninit_string(out_len);
        let write_pos = self.alloc_local(ValType::I32);
        let chunk_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(cur));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          let hit = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, cur);
          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32LtS);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(s_len));
            self.emit(Instruction::LocalGet(cur));
            self.emit(Instruction::I32Sub);
            self.emit(Instruction::LocalSet(chunk_len));

            self.emit(Instruction::LocalGet(dst));
            self.emit(Instruction::LocalGet(write_pos));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Const(12));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(s_tmp));
            self.emit(Instruction::LocalGet(cur));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Const(12));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(chunk_len));
            self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
            self.emit(Instruction::Br(2));
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::LocalGet(cur));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(chunk_len));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(cur));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(chunk_len));
          self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::LocalGet(chunk_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(write_pos));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(r_len));
          self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::LocalGet(r_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(write_pos));

          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(cur));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalSet(result));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(r_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(result));
    Ok(())
  }

  /// Pushes the UTF-8 byte length (`1`, `2`, `3`, or `0` if non-whitespace) of the Unicode
  /// `White_Space` codepoint starting at `s_local + 12 + pos_local` (bounded by `end_local`).
  fn emit_utf8_ws_len_at(&mut self, s_local: u32, pos_local: u32, end_local: u32) {
    let b0 = self.alloc_local(ValType::I32);
    let b1 = self.alloc_local(ValType::I32);
    let b2 = self.alloc_local(ValType::I32);

    self.emit(Instruction::LocalGet(s_local));
    self.emit(Instruction::LocalGet(pos_local));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Load8U(mem_u8(12)));
    self.emit(Instruction::LocalTee(b0));
    self.emit(Instruction::I32Const(0x80));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      // ASCII whitespace: ' ' (0x20) or '\t'..='\r' (0x09..=0x0D) -> 1 byte, else 0
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0x20));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0x09));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::I32Const(5));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::I32Or);
    }
    self.emit(Instruction::Else);
    {
      // 2-byte UTF-8 whitespace: U+0085 (C2 85) or U+00A0 (C2 A0)
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0xC2));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(pos_local));
      self.emit(Instruction::I32Const(2));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(end_local));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::I32And);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(s_local));
        self.emit(Instruction::LocalGet(pos_local));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(13)));
        self.emit(Instruction::LocalSet(b1));

        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalGet(b1));
        self.emit(Instruction::I32Const(0x85));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::LocalGet(b1));
        self.emit(Instruction::I32Const(0xA0));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::Select);
      }
      self.emit(Instruction::Else);
      {
        // 3-byte UTF-8 whitespace:
        // U+1680 (E1 9A 80), U+2000..=U+200A / U+2028 / U+2029 / U+202F (E2 80 xx),
        // U+205F (E2 81 9F), U+3000 (E3 80 80)
        self.emit(Instruction::LocalGet(pos_local));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end_local));
        self.emit(Instruction::I32LeU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(s_local));
          self.emit(Instruction::LocalGet(pos_local));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(13)));
          self.emit(Instruction::LocalSet(b1));

          self.emit(Instruction::LocalGet(s_local));
          self.emit(Instruction::LocalGet(pos_local));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(14)));
          self.emit(Instruction::LocalSet(b2));

          // E1 9A 80
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE1));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x9A));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);

          // E2 80 (80..=8A | A8 | A9 | AF)
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE2));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::I32Const(11));
          self.emit(Instruction::I32LtU);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xA8));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xA9));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xAF));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          // E2 81 9F
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE2));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x81));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x9F));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          // E3 80 80
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE3));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          let is_ws3 = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(is_ws3));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalGet(is_ws3));
          self.emit(Instruction::Select);
        }
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  fn emit_str_trim(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() || args.len() > 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`trim` expects 1 or 2 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let pat_tmp = if args.len() == 2 {
      self.emit_expr(&args[1])?;
      let p = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(p));
      Some(p)
    } else {
      None
    };

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let start = self.alloc_local(ValType::I32);
    let end = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(start));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::LocalSet(end));

    if let Some(p_tmp) = pat_tmp {
      let p_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(p_len));

      let j = self.alloc_local(ValType::I32);
      let m_ok = self.alloc_local(ValType::I32);

      // Trim leading matches of `p_tmp`
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GtU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::LocalSet(m_ok));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(start));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::LocalGet(p_tmp));
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(m_ok));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(m_ok));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(start));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // Trim trailing matches of `p_tmp`
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GtU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::LocalSet(m_ok));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(end));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::LocalGet(p_tmp));
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(m_ok));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(m_ok));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(end));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      let step_tmp = self.alloc_local(ValType::I32);
      let cp_start = self.alloc_local(ValType::I32);

      // Trim leading ASCII & Unicode White_Space scalar values
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));
        self.emit_utf8_ws_len_at(s_tmp, start, end);
        self.emit(Instruction::LocalTee(step_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(step_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(start));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // Trim trailing ASCII & Unicode White_Space scalar values
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::I32LeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(cp_start));

        // Walk back across UTF-8 continuation bytes (`(b & 0xC0) == 0x80`)
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::LocalGet(start));
          self.emit(Instruction::I32LeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::I32Const(0xC0));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(cp_start));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit_utf8_ws_len_at(s_tmp, cp_start, end);
        self.emit(Instruction::LocalTee(step_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(cp_start));
        self.emit(Instruction::LocalGet(step_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(cp_start));
        self.emit(Instruction::LocalSet(end));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }

    let out_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(end));
    self.emit(Instruction::LocalGet(start));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(out_len));

    let dst = self.emit_str_copy_range(s_tmp, start, out_len);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  fn emit_str_compare(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(a_expr)?;
    let a_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(a_tmp));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b_tmp));

    let a_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(a_len));

    let b_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(b_len));

    let min_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(a_len));
    self.emit(Instruction::LocalGet(b_len));
    self.emit(Instruction::LocalGet(a_len));
    self.emit(Instruction::LocalGet(b_len));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(min_len));

    let cmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(cmp));

    let i_tmp = self.alloc_local(ValType::I32);
    let ba = self.alloc_local(ValType::I32);
    let bb = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(min_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(a_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalSet(ba));

      self.emit(Instruction::LocalGet(b_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalSet(bb));

      self.emit(Instruction::LocalGet(ba));
      self.emit(Instruction::LocalGet(bb));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(-1));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalGet(ba));
      self.emit(Instruction::LocalGet(bb));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::LocalSet(cmp));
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

    self.emit(Instruction::LocalGet(cmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::LocalGet(b_len));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(-1));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::LocalGet(b_len));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::LocalSet(cmp));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(cmp));
    self.emit(Instruction::F64ConvertI32S);
    Ok(())
  }

  fn emit_alloc_list_of_len(&mut self, len_local: u32, desc_id: i32) -> u32 {
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Const((i32::MAX - 16) >> 3));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let total_bytes = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Const(3));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalTee(total_bytes));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(desc_id & 0xFFFF));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(12)));
    dst
  }

  /// Validates `idx_f64 >= 0.0 && idx_f64 == trunc(idx_f64) && idx_f64 < f64(len_local)`
  /// (trapping on negative, fractional, NaN, or out-of-bounds indices, matching `&list:nth`),
  /// then converts `idx_f64` to a `u32` local.
  fn emit_checked_list_index(&mut self, idx_f64_local: u32, len_local: u32) -> u32 {
    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(idx_tmp));
    idx_tmp
  }

  fn emit_list_assoc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
    val_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let val_eff = self.effective_type(val_expr);
    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_list_elem_type(expr_ty))
      .unwrap_or_else(|| val_eff.clone());
    let elem_ty = merge_type_evidence(&raw_elem, &val_eff);
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));

    self.emit_expr(val_expr)?;
    let val_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let idx_tmp = self.emit_checked_list_index(idx_f64, len_tmp);

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if elem_is_heap {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(16, elem_val_ty);

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

      if elem_is_heap {
        let i_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::LocalGet(len_tmp));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::Call(FN_RC_DUP));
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
      }

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(16, elem_val_ty);

      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_list_dissoc(&mut self, xs_expr: &PerceusExpr, idx_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let idx_tmp = self.emit_checked_list_index(idx_f64, len_tmp);

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::I32Const(desc_id));
    self.emit(Instruction::Call(FN_SET_REMOVE_AT));
    Ok(())
  }

  fn emit_list_slice(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 || args.len() > 3 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&list:slice` expects 2 or 3 arguments, got {}", args.len()),
      ));
    }
    let xs_eff = self.effective_type(&args[0]);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(&args[0])?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    self.emit_expr(&args[1])?;
    self.emit(Instruction::I32TruncSatF64S);
    let mut_from = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(mut_from));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalGet(mut_from));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GtS);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalTee(mut_from));
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::LocalGet(mut_from));
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(mut_from));

    let mut_to = self.alloc_local(ValType::I32);
    if args.len() == 3 {
      self.emit_expr(&args[2])?;
      self.emit(Instruction::I32TruncSatF64S);
      self.emit(Instruction::LocalTee(mut_to));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalGet(mut_to));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GtS);
      self.emit(Instruction::Select);
      self.emit(Instruction::LocalTee(mut_to));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::LocalGet(mut_to));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::LocalSet(mut_to));
    } else {
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::LocalSet(mut_to));
    }

    let out_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(mut_to));
    self.emit(Instruction::LocalGet(mut_from));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalGet(mut_to));
    self.emit(Instruction::LocalGet(mut_from));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(out_len));

    let dst = self.emit_alloc_list_of_len(out_len, desc_id);
    self.emit(Instruction::LocalGet(out_len));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(mut_from));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(out_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

      if elem_is_heap {
        let i_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::LocalGet(dst));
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
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  fn emit_list_concat(&mut self, expr_ty: &CalcitTypeAnnotation, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() {
      return self.emit_list_literal(expr_ty, None, &[]);
    }
    let mut elem_acc = extract_list_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let mut list_tmps = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      if let Some(et) = extract_list_elem_type(eff.as_ref()) {
        elem_acc = merge_type_evidence(&elem_acc, &et);
      }
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      list_tmps.push(tmp);
    }
    let elem_is_heap = classify_ownership(elem_acc.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    let total_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(total_len));
    for &lt in &list_tmps {
      self.emit(Instruction::LocalGet(total_len));
      self.emit(Instruction::LocalGet(lt));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_len));
    }

    let dst = self.emit_alloc_list_of_len(total_len, desc_id);
    let write_off = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(write_off));

    for lt in list_tmps {
      let sub_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(lt));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalTee(sub_len));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(write_off));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(lt));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(sub_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        if elem_is_heap {
          let i_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(sub_len));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            self.emit(Instruction::LocalGet(lt));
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
        }

        self.emit(Instruction::LocalGet(write_off));
        self.emit(Instruction::LocalGet(sub_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(write_off));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(lt));
      self.emit(Instruction::Call(FN_RC_DROP));
    }

    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  fn emit_list_reverse(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    // When `xs.rc == 1`, reverse uniform 8-byte slots in place with a two-pointer swap.
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let lo = self.alloc_local(ValType::I32);
        let hi = self.alloc_local(ValType::I32);
        let lo_addr = self.alloc_local(ValType::I32);
        let hi_addr = self.alloc_local(ValType::I32);
        let lo_val = self.alloc_local(elem_val_ty);
        let hi_val = self.alloc_local(elem_val_ty);

        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(lo));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(hi));

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(lo));
          self.emit(Instruction::LocalGet(hi));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::LocalGet(lo));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalTee(lo_addr));
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(lo_val));

          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::LocalGet(hi));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalTee(hi_addr));
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(hi_val));

          self.emit(Instruction::LocalGet(lo_addr));
          self.emit(Instruction::LocalGet(hi_val));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(hi_addr));
          self.emit(Instruction::LocalGet(lo_val));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(lo));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(lo));

          self.emit(Instruction::LocalGet(hi));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(hi));

          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
      let i_tmp = self.alloc_local(ValType::I32);
      let val_tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::I32Const(0));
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
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(val_tmp));

        if elem_is_heap {
          self.emit(Instruction::LocalGet(val_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(16, elem_val_ty);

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
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  fn emit_list_contains_index(&mut self, xs_expr: &PerceusExpr, idx_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_list_count(xs_expr)?;
    let len_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(len_f64));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(idx_f64));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::LocalGet(len_f64));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);
    Ok(())
  }

  fn emit_list_includes(&mut self, xs_expr: &PerceusExpr, elem_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_eff = self.effective_type(elem_expr);
    let raw_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let merged_elem = merge_type_evidence(&raw_elem, &elem_eff);
    let elem_val_ty = wasm_val_type(merged_elem.as_ref());
    let elem_is_heap = effective_ownership(elem_expr.ownership, merged_elem.as_ref()).is_heap_managed();

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(elem_expr)?;
    let elem_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(elem_tmp));

    self.emit_set_find_index_with_depth(xs_tmp, elem_tmp, merged_elem.as_ref(), 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if elem_is_heap {
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  fn emit_set_union_locals(
    &mut self,
    acc_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed() && elem_val_ty == ValType::I32;

    let rhs_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(rhs_len));

    let i_tmp = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(rhs_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(rhs_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      if elem_is_heap {
        self.emit(Instruction::LocalGet(cur_elem));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      let next_acc = self.emit_set_include_one(acc_local, cur_elem, elem_ty)?;
      self.emit(Instruction::LocalGet(next_acc));
      self.emit(Instruction::LocalSet(acc_local));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    Ok(acc_local)
  }

  fn emit_set_difference_locals(
    &mut self,
    acc_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    let rhs_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(rhs_len));

    let i_tmp = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(rhs_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(rhs_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit_set_find_index_with_depth(acc_local, cur_elem, elem_ty, 0)?;
      self.emit(Instruction::LocalTee(idx_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(acc_local));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_SET_REMOVE_AT));
      self.emit(Instruction::LocalSet(acc_local));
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

    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    Ok(acc_local)
  }

  fn emit_set_intersection_locals(
    &mut self,
    lhs_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    let lhs_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(lhs_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(lhs_len));

    let dst = self.emit_alloc_list_of_len(lhs_len, desc_id);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));

    let i_tmp = self.alloc_local(ValType::I32);
    let out_len = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(out_len));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(lhs_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(lhs_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit_set_find_index_with_depth(rhs_local, cur_elem, elem_ty, 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if elem_is_heap {
          self.emit(Instruction::LocalGet(cur_elem));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(out_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(cur_elem));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(out_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(out_len));
      }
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

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(out_len));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(lhs_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    Ok(dst)
  }

  fn emit_set_union(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_set_variadic_op(expr_ty, &[a_expr, b_expr], SetBinOp::Union)
  }

  fn emit_set_difference(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    self.emit_set_variadic_op(a_eff.as_ref(), &[a_expr, b_expr], SetBinOp::Difference)
  }

  fn emit_set_intersection(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_set_variadic_op(expr_ty, &[a_expr, b_expr], SetBinOp::Intersection)
  }

  fn emit_set_variadic_op(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[&PerceusExpr],
    op: SetBinOp,
  ) -> Result<(), PerceusCodegenError> {
    let mut elem_acc = extract_set_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let mut tmps = Vec::with_capacity(args.len());
    for &arg in args {
      let eff = self.effective_type(arg);
      if let Some(et) = extract_set_elem_type(eff.as_ref()) {
        elem_acc = merge_type_evidence(&elem_acc, &et);
      }
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      tmps.push(tmp);
    }
    let mut acc = tmps[0];
    for &rhs in &tmps[1..] {
      acc = match op {
        SetBinOp::Union => self.emit_set_union_locals(acc, rhs, elem_acc.as_ref())?,
        SetBinOp::Difference => self.emit_set_difference_locals(acc, rhs, elem_acc.as_ref())?,
        SetBinOp::Intersection => self.emit_set_intersection_locals(acc, rhs, elem_acc.as_ref())?,
      };
    }
    self.emit(Instruction::LocalGet(acc));
    Ok(())
  }

  fn emit_map_merge(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_map_variadic_merge(expr_ty, &[a_expr, b_expr])
  }

  fn emit_map_variadic_merge(&mut self, expr_ty: &CalcitTypeAnnotation, args: &[&PerceusExpr]) -> Result<(), PerceusCodegenError> {
    let (mut k_acc, mut v_acc) =
      extract_map_kv_types(expr_ty).unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let mut tmps = Vec::with_capacity(args.len());
    for &arg in args {
      let eff = self.effective_type(arg);
      if let Some((kt, vt)) = extract_map_kv_types(eff.as_ref()) {
        k_acc = merge_type_evidence(&k_acc, &kt);
        v_acc = merge_type_evidence(&v_acc, &vt);
      }
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      tmps.push(tmp);
    }
    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let v_val_ty = wasm_val_type(v_acc.as_ref());
    let k_is_heap = classify_ownership(k_acc.as_ref()).is_heap_managed() && k_val_ty == ValType::I32;
    let v_is_heap = classify_ownership(v_acc.as_ref()).is_heap_managed() && v_val_ty == ValType::I32;

    let acc = tmps[0];
    for &rhs in &tmps[1..] {
      let rhs_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(rhs));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(rhs_len));

      let i_tmp = self.alloc_local(ValType::I32);
      let entry_addr = self.alloc_local(ValType::I32);
      let k_tmp = self.alloc_local(k_val_ty);
      let v_tmp = self.alloc_local(v_val_ty);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(rhs_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(rhs));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalTee(entry_addr));
        self.emit_load_slot(16, k_val_ty);
        self.emit(Instruction::LocalSet(k_tmp));

        self.emit(Instruction::LocalGet(entry_addr));
        self.emit_load_slot(24, v_val_ty);
        self.emit(Instruction::LocalSet(v_tmp));

        if k_is_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        if v_is_heap {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }

        let next_acc = self.emit_map_put_kv(acc, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next_acc));
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(rhs));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(acc));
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
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let mut cg = FnCodegen::new(owner, perceus_fn, false, env, type_sec, sig_cache);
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

fn compile_lambda_fn(
  entry: &LambdaEntry,
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let mut cg = FnCodegen::new(&entry.owner, &entry.func, true, env, type_sec, sig_cache);
  let c_layout = &env.registry.closures[entry.closure_layout_idx];
  let mut cap_slots: Vec<(usize, u32, ValType, RcOwnershipClass)> = Vec::with_capacity(entry.captures.len());
  for (i, (cap_param, cap_val_ty, cap_eff_ty)) in entry.captures.iter().enumerate() {
    let cap_own = c_layout.captures[i].1;
    let wasm_idx = cg.bind_local_typed(cap_param.local(), *cap_val_ty, cap_eff_ty.clone());
    cap_slots.push((i, wasm_idx, *cap_val_ty, cap_own));
  }

  let ret_ty = wasm_val_type(entry.ret_eff_ty.as_ref());
  let has_recur = entry.func.body.iter().any(expr_contains_recur);
  let shared_env_local = cg.alloc_local(ValType::I32);
  if has_recur {
    cg.emit(Instruction::LocalGet(0));
    cg.emit(Instruction::LocalSet(shared_env_local));
    cg.emit(Instruction::Loop(BlockType::Result(ret_ty)));
    cg.block_depth += 1;
    cg.recur_loop_depth = Some(cg.block_depth);
    for &(i, wasm_idx, cap_val_ty, cap_own) in &cap_slots {
      cg.emit(Instruction::LocalGet(0));
      cg.emit_load_slot(ClosureLayout::capture_offset(i), cap_val_ty);
      cg.emit(Instruction::LocalSet(wasm_idx));
      if cap_own.is_heap_managed() {
        cg.emit(Instruction::LocalGet(wasm_idx));
        cg.emit(Instruction::Call(FN_RC_DUP));
      }
    }
    cg.emit_sequence(&entry.func.body)?;
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  } else {
    for &(i, wasm_idx, cap_val_ty, _) in &cap_slots {
      cg.emit(Instruction::LocalGet(0));
      cg.emit_load_slot(ClosureLayout::capture_offset(i), cap_val_ty);
      cg.emit(Instruction::LocalSet(wasm_idx));
    }
    // When `env_ptr != 0 && env_ptr.rc == 1`, transfer capture ownership directly into
    // WASM locals and `$free(env_ptr)` in the prologue so captured values keep `rc == 1`.
    cg.emit(Instruction::LocalGet(0));
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      cg.emit(Instruction::LocalGet(0));
      cg.emit(Instruction::I32Load(mem_i32(0)));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      {
        cg.emit(Instruction::LocalGet(0));
        cg.emit(Instruction::Call(FN_FREE));
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::LocalSet(shared_env_local));
      }
      cg.emit(Instruction::Else);
      {
        for &(_, wasm_idx, _, cap_own) in &cap_slots {
          if cap_own.is_heap_managed() {
            cg.emit(Instruction::LocalGet(wasm_idx));
            cg.emit(Instruction::Call(FN_RC_DUP));
          }
        }
        cg.emit(Instruction::LocalGet(0));
        cg.emit(Instruction::LocalSet(shared_env_local));
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    cg.emit_sequence(&entry.func.body)?;
  }

  let ret_tmp = cg.alloc_local(ret_ty);
  cg.emit(Instruction::LocalSet(ret_tmp));
  cg.emit(Instruction::LocalGet(shared_env_local));
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::LocalGet(shared_env_local));
  cg.emit(Instruction::Call(FN_RC_DROP));
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
  cg.emit(Instruction::LocalGet(ret_tmp));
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

  #[test]
  fn capturing_closures_nested_envs_and_higher_order_list_ops_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-closures)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.closures/main!) (:mode :native) (:reload-fn 'demo.closures/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.closures
    %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Number)
          :examples $ []
          :schema nil
        'bonus-for $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bonus-for (n) (&* n 2)
          :examples $ []
          :schema $ quote $ Fn Number (-> Number)
        'apply-fn $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn apply-fn (f x) (f x)
          :examples $ []
          :schema $ quote $ Fn (Fn Number (-> Number)) Number (-> Number)
        'make-nested-scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn make-nested-scorer (prefix base-user tags)
            fn (scale)
              hint-fn $ Fn Number (-> (Fn User (-> Number)))
              fn (u)
                hint-fn $ Fn User (-> Number)
                let
                    full $ &str:concat prefix (:name u)
                  &+
                    &* scale (&+ (:score u) (:score base-user))
                    &+ (&str:count full) (count tags)
          :examples $ []
          :schema $ quote $ Fn String User (List String) (-> (Fn Number (-> (Fn User (-> Number)))))
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                prefix $ &str:concat |vip |-
                base-user $ User :name (&str:concat |ro |ot) :score 10
                tags $ [] (&str:concat |t |1) (&str:concat |t |2)
                outer $ make-nested-scorer prefix base-user tags
                scorer2 $ outer 2
                _unused-inner $ outer 5
                c1 $ scorer2 (User :name |ada :score 5)
                c2 $ scorer2 (User :name |bo :score 3)
                users $ []
                  User :name |ada :score 10
                  User :name |bob :score 3
                  User :name |cy :score 8
                suffix $ &str:concat |- |ok
                mapped $ map users $ fn (u)
                  hint-fn $ Fn User (-> User)
                  &struct:assoc
                    &struct:assoc u :name (&str:concat (:name u) suffix)
                    , :score (&+ (:score u) (count suffix))
                min-score 10
                filtered $ filter mapped $ fn (u)
                  hint-fn $ Fn User (-> Bool)
                  &>= (:score u) min-score
                reduced $ reduce filtered 0 $ fn (acc u)
                  hint-fn $ Fn Number User (-> Number)
                  &+ acc (&+ (:score u) (&str:count (:name u)))
                top-val $ apply-fn bonus-for 6
              &+ (&+ c1 c2) (&+ reduced top-val)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.closures
"#;
    let perceus = compile_snapshot_to_perceus(
      snapshot,
      "demo.closures",
      &["User", "bonus-for", "apply-fn", "make-nested-scorer", "main!"],
    );
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.closures".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit capturing closures + map/filter/reduce Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // c1 = 2*(5+10) + (7+2) = 39
    // c2 = 2*(3+10) + (6+2) = 34
    // reduced = (13+6) + (11+5) = 35
    // top-val = 12
    // total = 39 + 34 + 35 + 12 = 120
    assert_eq!(metrics.result, 120.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "all closure capture environments (called, shared, and uncalled) must drop to zero leaks"
    );
  }

  #[test]
  fn map_string_user_rc1_inplace_updates_and_shared_persistence_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-map)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.map/main!) (:mode :native) (:reload-fn 'demo.map/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.map
    %{} 'FileEntry
      :defs $ {}
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Number)
          :examples $ []
          :schema nil
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                k-ada $ &str:concat |ad |a
                k-bob $ &str:concat |bo |b
                k-cy $ &str:concat |c |y
                m-init $ {}
                  k-ada $ User :name |Ada :score 10
                  k-bob $ User :name |Bob :score 20
                u0 $ &{}
                u1 $ assoc u0 |a (User :name |A1 :score 1)
                u2 $ .assoc (.assoc u1 |b (User :name |B1 :score 2)) |c (User :name |C1 :score 3)
                u3 $ assoc u2 |b (User :name |B2 :score 22)
                u4 $ .dissoc u3 |a
                m-shared-1 $ .assoc (assoc m-init |ada (User :name |Ada-New :score 99)) k-cy (User :name |Cy :score 30)
                m-shared-2 $ dissoc m-init |bob
                orig-ada $ match (.get m-init (&str:concat |ad |a))
                  (:some u) (:score u)
                  (:none) -100
                orig-has-bob $ if (contains? m-init |bob) 5 0
                new-ada $ match (get m-shared-1 |ada)
                  (:some u) (:score u)
                  (:none) -100
                new-cy $ match (&map:get m-shared-1 |cy)
                  (:some u) (:score u)
                  (:none) -100
                s2-no-bob $ if (.contains-key? m-shared-2 |bob) -100 7
                s2-len $ .len m-shared-2
                u4-reordered $ {}
                  |c $ User :name (&str:concat |C |1) :score 3
                  |b $ User :name (&str:concat |B |2) :score 22
                eq-ok $ if (= u4 u4-reordered) 11 0
                empty-ok $ if (and (empty? (&{})) (not (.empty? u4))) 13 0
                tm $ {} (:x 40) (:y 2)
                tag-val $ .unwrap-or (get tm :x) 0
              &+
                &+
                  &+ (count u4) orig-ada
                  &+ orig-has-bob (&+ new-ada new-cy)
                &+
                  &+ (&+ s2-no-bob s2-len) (&+ eq-ok empty-ok)
                  , tag-val
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.map
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.map", &["User", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.map".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit Map<String, User> Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // 2 + 10 + 5 + 99 + 30 + 7 + 1 + 11 + 13 + 40 = 218
    assert_eq!(metrics.result, 218.0);
    assert!(
      metrics.reuse_hits >= 4,
      "expected rc == 1 Map insert/overwrite/dissoc reuse hits, got {}",
      metrics.reuse_hits
    );
    assert_eq!(metrics.live_allocs, 0, "all Map keys and User values must drop with zero leaks");
  }

  #[test]
  fn set_string_rc1_inplace_updates_sharing_and_order_independent_equals_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-set)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.set/main!) (:mode :native) (:reload-fn 'demo.set/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.set
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s-lit $ #{} (&str:concat |al |pha) (&str:concat |be |ta) (&str:concat |al |pha)
                s0 $ #{}
                s1 $ include s0 (&str:concat |k |1)
                s2 $ .include (.include (.include s1 (&str:concat |k |2)) (&str:concat |k |3)) (&str:concat |k |2)
                s3 $ exclude s2 (&str:concat |k |1)
                s-add $ include s-lit |gamma
                s-rem $ .exclude s-lit |alpha
                orig-ok $ if (and (contains? s-lit (&str:concat |al |pha)) (not (includes? s-lit |gamma))) 10 0
                rem-ok $ if (and (.includes? s-rem |beta) (not (contains? s-rem |alpha))) 20 0
                s3-rev $ #{} (&str:concat |k |3) (&str:concat |k |2)
                eq-ok $ if (= s3 s3-rev) 30 0
                ne-ok $ if (= s3 s-lit) 0 40
                empty-ok $ if (and (empty? (#{})) (not (.empty? s3))) 50 0
              &+
                &+ (&+ (count s-lit) (.len s3)) (&+ (count s-add) (.len s-rem))
                &+ (&+ orig-ok rem-ok) (&+ eq-ok (&+ ne-ok empty-ok))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.set
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.set", &["main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.set".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit Set<String> Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // 2 + 2 + 3 + 1 + 10 + 20 + 30 + 40 + 50 = 158
    assert_eq!(metrics.result, 158.0);
    assert!(
      metrics.reuse_hits >= 2,
      "expected rc == 1 Set include/exclude reuse hits, got {}",
      metrics.reuse_hits
    );
    assert_eq!(metrics.live_allocs, 0, "all Set<String> elements must drop with zero leaks");
  }

  #[test]
  fn deftype_aliases_over_heap_map_set_list_and_scalars_drop_with_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-deftype-aliases)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.aliases/main!) (:mode :native) (:reload-fn 'demo.aliases/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.aliases
    %{} 'FileEntry
      :defs $ {}
        'Score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Score Number
          :examples $ []
          :schema nil
        'User $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct User (:name String) (:score Score)
          :examples $ []
          :schema nil
        'UserMap $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype UserMap (Map String User)
          :examples $ []
          :schema nil
        'TagSet $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype TagSet (Set String)
          :examples $ []
          :schema nil
        'UserList $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype UserList (List User)
          :examples $ []
          :schema nil
        'summarize $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn summarize (users tags roster)
            let
                ada-score $ match (.get users |ada)
                  (:some u) (:score u)
                  (:none) 0
                has-core $ if (.includes? tags |core) 5 0
                roster-sum $ reduce roster 0 $ fn (acc u)
                  hint-fn $ Fn Number User (-> Number)
                  &+ acc (:score u)
              &+ (&+ ada-score has-core) roster-sum
          :examples $ []
          :schema $ quote $ Fn UserMap TagSet UserList (-> Score)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                m $ {} ((&str:concat |ad |a) (User :name |Ada :score 20))
                s $ #{} (&str:concat |co |re) (&str:concat |wa |sm)
                xs $ [] (User :name |Bo :score 17)
              summarize m s xs
          :examples $ []
          :schema $ quote $ Fn (-> Score)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.aliases
"#;
    let perceus = compile_snapshot_to_perceus(
      snapshot,
      "demo.aliases",
      &["Score", "User", "UserMap", "TagSet", "UserList", "summarize", "main!"],
    );
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.aliases".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit deftype alias Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // 20 + 5 + 17 = 42
    assert_eq!(metrics.result, 42.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "heap Map/Set/List behind deftype aliases must register drop descriptors and leave zero live_allocs"
    );
  }

  #[test]
  fn any_box_downcast_aliases_heap_payloads_and_structural_equality_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-any)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.any/main!) (:mode :native) (:reload-fn 'demo.any/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.any
    %{} 'FileEntry
      :defs $ {}
        'Score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftype Score Number
          :examples $ []
          :schema nil
        'Item $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Item (:label String) (:qty Score)
          :examples $ []
          :schema nil
        'box-as-score $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn box-as-score (s)
            any:box s
          :examples $ []
          :schema $ quote $ Fn Score (-> Any)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                b-num $ box-as-score 25
                b-str $ any:box (&str:concat |hel |lo)
                b-item $ any:box (Item :label (&str:concat |ca |rd) :qty 12)
                b-item-2 $ any:box (Item :label |card :qty 12)
                b-item-diff $ any:box (Item :label |other :qty 12)
                hit-num $ match (any:downcast b-num Number)
                  (:some n) n
                  (:none) -100
                miss-num $ match (any:downcast b-str Number)
                  (:some n) n
                  (:none) 5
                hit-str $ match (any:downcast b-str String)
                  (:some s) (&str:count s)
                  (:none) -100
                miss-item $ match (any:downcast b-item String)
                  (:some s) (&str:count s)
                  (:none) 3
                hit-item $ match (any:downcast b-item Item)
                  (:some it) (&+ (:qty it) (&str:count (:label it)))
                  (:none) -100
                eq-same $ if (&= b-item b-item-2) 7 0
                eq-diff $ if (not (&= b-item-2 b-item-diff)) 2 0
                eq-cross $ if (not (&= b-num b-str)) 1 0
              &+ hit-num
                &+ miss-num
                  &+ hit-str
                    &+ miss-item
                      &+ hit-item
                        &+ eq-same (&+ eq-diff eq-cross)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.any
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.any", &["Score", "Item", "box-as-score", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.any".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit AnyBox/AnyDowncast Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // 25 + 5 + 5 + 3 + (12 + 4) + 7 + 2 + 1 = 64
    assert_eq!(metrics.result, 64.0);
    assert_eq!(metrics.live_allocs, 0, "Any boxes and heap payloads must drop to 0 live_allocs");
  }

  #[test]
  fn dyn_trait_vtable_trampolines_and_heterogeneous_list_dispatch_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-dyn)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dyn/main!) (:mode :native) (:reload-fn 'demo.dyn/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.dyn
    %{} 'FileEntry
      :defs $ {}
        'Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait Scorer
            .score $ Fn Self Number (-> Number)
            .tag-len $ Fn Self (-> Number)
          :examples $ []
          :schema nil
        'Card $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Card (:title String) (:pts Number) (:impls Scorer)
          :examples $ []
          :schema nil
        'Card:Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Card Scorer
            .score $ fn (self scale)
              hint-fn $ Fn Card Number (-> Number)
              &* (:pts self) scale
            .tag-len $ fn (self)
              hint-fn $ Fn Card (-> Number)
              &str:count (:title self)
          :examples $ []
          :schema nil
        'Badge $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum Badge (:gold String) (:flat Number) (:impls Scorer)
          :examples $ []
          :schema nil
        'Badge:Scorer $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Badge Scorer
            .score $ fn (self scale)
              hint-fn $ Fn Badge Number (-> Number)
              match self
                (:gold label) (&+ (&str:count label) scale)
                (:flat v) (&+ v scale)
            .tag-len $ fn (self)
              hint-fn $ Fn Badge (-> Number)
              match self
                (:gold label) (&str:count label)
                (:flat _) 1
          :examples $ []
          :schema nil
        'sum-scorers $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn sum-scorers (items)
            foldl items 0 $ fn (acc item)
              hint-fn $ Fn Number (Dyn Scorer) (-> Number)
              &+ acc (&+ (.score item 2) (&trait-call Scorer :tag-len item))
          :examples $ []
          :schema $ quote $ Fn (List (Dyn Scorer)) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                c $ Card :title (&str:concat |ac |e) :pts 10
                b1 $ Badge :gold (&str:concat |st |ar)
                b2 $ Badge :flat 7
                d1 $ dyn:box c Scorer
                d1-copy $ dyn:box (Card :title |ace :pts 10) Scorer
                eq-ok $ if (&= d1 d1-copy) 5 0
                items $ [] d1 (dyn:box b1 Scorer) (dyn:box b2 Scorer)
              &+ (sum-scorers items) eq-ok
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dyn
"#;
    let perceus = compile_snapshot_to_perceus(
      snapshot,
      "demo.dyn",
      &["Scorer", "Card", "Card:Scorer", "Badge", "Badge:Scorer", "sum-scorers", "main!"],
    );
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.dyn".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit DynTrait Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // d1: 10*2 + 3 = 23; b1: (4+2) + 4 = 10; b2: (7+2) + 1 = 10; eq-ok: 5 => 48
    assert_eq!(metrics.result, 48.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "heterogeneous List<dyn Trait> and heap inner structs/enums must drop to 0 live_allocs"
    );
  }

  #[test]
  fn wasi_start_println_eprintln_and_str_execute_with_zero_leaks() {
    use std::sync::Mutex;
    use wasmtime::{Caller, Linker};

    let _guard = program::lock_program_test_state();
    {
      use calcit_core::builtins::{self, RegisteredProcDescriptor};
      use calcit_core::calcit::{Calcit, CalcitErr, DYNAMIC_TYPE, ProcTypeSignature};

      fn noop_log(_xs: Vec<Calcit>, _call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
        Ok(Calcit::Unit)
      }

      let log_sig = ProcTypeSignature {
        arg_types: vec![Arc::new(CalcitTypeAnnotation::Variadic(DYNAMIC_TYPE.clone()))],
        return_type: Arc::new(CalcitTypeAnnotation::Unit),
      };
      for name in ["echo", "println", "eprintln"] {
        if !builtins::is_registered_proc(name) {
          builtins::register_import_proc_with_descriptor(
            name,
            noop_log,
            RegisteredProcDescriptor {
              type_signature: Some(log_sig.clone()),
              ..Default::default()
            },
          );
        }
      }
    }
    let snapshot = r#"{} (:package |wasm-perceus-wasi-stdio)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.wasi/main!) (:mode :native) (:reload-fn 'demo.wasi/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.wasi
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                msg $ str |sum= (&+ 20 22) |- true |- :ok
              do
                println msg 7
                eprintln |warn-line false
          :examples $ []
          :schema $ quote $ Fn (-> Unit) (:features :io)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.wasi
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.wasi", &["main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.wasi".to_owned(), "main!".to_owned())),
        wasi: true,
        ..Default::default()
      },
    )
    .expect("emit WASI Perceus wasm");

    let stdout_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let stderr_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let out_cap = stdout_buf.clone();
    let err_cap = stderr_buf.clone();

    let engine = Engine::default();
    let module = WasmModule::new(&engine, &wasm).expect("compile WASI Perceus wasm");
    let mut linker = Linker::new(&engine);
    linker
      .func_wrap(
        "wasi_snapshot_preview1",
        "fd_write",
        move |mut caller: Caller<'_, ()>, fd: i32, iovs_ptr: i32, iovs_len: i32, nwritten_ptr: i32| -> i32 {
          let mem = caller.get_export("memory").and_then(|e| e.into_memory()).expect("memory");
          let mut total = 0u32;
          for i in 0..(iovs_len as usize) {
            let base = (iovs_ptr as usize) + i * 8;
            let data = mem.data(&caller);
            let ptr = u32::from_le_bytes(data[base..base + 4].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(data[base + 4..base + 8].try_into().unwrap()) as usize;
            let slice = data[ptr..ptr + len].to_vec();
            if fd == 1 {
              out_cap.lock().unwrap().extend_from_slice(&slice);
            } else if fd == 2 {
              err_cap.lock().unwrap().extend_from_slice(&slice);
            }
            total += len as u32;
          }
          mem.data_mut(&mut caller)[nwritten_ptr as usize..(nwritten_ptr as usize) + 4].copy_from_slice(&total.to_le_bytes());
          0
        },
      )
      .expect("bind fd_write");

    let mut store = Store::new(&engine, ());
    let instance = linker.instantiate(&mut store, &module).expect("instantiate WASI Perceus module");
    instance
      .get_typed_func::<(), ()>(&mut store, "_start")
      .expect("exported _start")
      .call(&mut store, ())
      .expect("call _start");
    let live_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
      .expect("__perceus_live_allocs")
      .call(&mut store, ())
      .expect("read live_allocs");

    assert_eq!(String::from_utf8_lossy(&stdout_buf.lock().unwrap()), "sum=42-true-:ok 7\n");
    assert_eq!(String::from_utf8_lossy(&stderr_buf.lock().unwrap()), "warn-line false\n");
    assert_eq!(live_allocs, 0, "WASI _start stdio run must leave zero live_allocs");
  }

  #[test]
  fn list_heap_dissoc_inplace_and_shared_plus_fractional_index_trap() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-list-dissoc-rc)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.dissoc/main!) (:mode :native) (:reload-fn 'demo.dissoc/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.dissoc
    %{} 'FileEntry
      :defs $ {}
        'bad-frac! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-frac! ()
            let
                xs $ [] (&str:concat |a |1) (&str:concat |b |2)
                ys $ &list:dissoc xs 0.5
              &list:count ys
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :export $ quote $ defwasm-export bad_frac
        'bad-neg! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn bad-neg! ()
            let
                xs $ [] (&str:concat |a |1) (&str:concat |b |2)
                ys $ &list:assoc xs -1 (&str:concat |z |9)
              &list:count ys
          :examples $ []
          :schema $ quote $ Fn (-> Number)
          :export $ quote $ defwasm-export bad_neg
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                unique-xs $ [] (&str:concat |al |pha) (&str:concat |be |ta) (&str:concat |ga |mma)
                after-unique $ &list:dissoc unique-xs 1
                shared-xs $ [] (&str:concat |on |e) (&str:concat |tw |o) (&str:concat |th |ree)
                after-shared $ &list:dissoc shared-xs 0
                u0 $ &str:count (&list:nth after-unique 0)
                u1 $ &str:count (&list:nth after-unique 1)
                s0 $ &str:count (&list:nth after-shared 0)
                orig0 $ &str:count (&list:nth shared-xs 0)
              &+ u0 (&+ u1 (&+ s0 orig0))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.dissoc
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.dissoc", &["bad-frac!", "bad-neg!", "main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.dissoc".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit list dissoc Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // alpha (5) + gamma (5) + two (3) + one (3) = 16
    assert_eq!(metrics.result, 16.0);
    assert!(
      metrics.reuse_hits >= 1,
      "expected in-place reuse hit on rc == 1 List<String> dissoc"
    );
    assert_eq!(
      metrics.live_allocs, 0,
      "unique and shared List<String> dissoc must leave 0 live_allocs"
    );

    let engine = Engine::default();
    let module = WasmModule::new(&engine, &wasm).expect("compile wasm");
    for export in ["demo.dissoc/bad-frac!", "demo.dissoc/bad-neg!"] {
      let mut store = Store::new(&engine, ());
      let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm");
      let f = instance.get_typed_func::<(), f64>(&mut store, export).expect("get bad index fn");
      assert!(f.call(&mut store, ()).is_err(), "expected `{export}` to trap on invalid index");
    }
  }

  #[test]
  fn trait_impl_lambda_supertrait_dyn_dispatch_and_merge_lambda_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-supertrait-lambda)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.super/main!) (:mode :native) (:reload-fn 'demo.super/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.super
    %{} 'FileEntry
      :defs $ {}
        'BaseScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait BaseScore
            .base-pts $ Fn Self (-> Number)
          :examples $ []
          :schema $ quote Trait
        'RichScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait RichScore (requires BaseScore)
            .scaled-pts $ Fn Self Number (-> Number)
          :examples $ []
          :schema $ quote Trait
        'OtherTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ deftrait OtherTrait
            .base-pts $ Fn Self (-> Number)
          :examples $ []
          :schema $ quote Trait
        'Token $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defstruct Token (:label String) (:weight Number) (:impls BaseScore OtherTrait RichScore)
          :examples $ []
          :schema nil
        'Token:BaseScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Token BaseScore
            .base-pts $ fn (self)
              hint-fn $ Fn Token (-> Number)
              &+ (:weight self) (&str:count (:label self))
          :examples $ []
          :schema nil
        'Token:OtherTrait $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Token OtherTrait
            .base-pts $ fn (self)
              hint-fn $ Fn Token (-> Number)
              , 9999
          :examples $ []
          :schema nil
        'Token:RichScore $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defimpl Token RichScore
            .scaled-pts $ fn (self factor)
              hint-fn $ Fn Token Number (-> Number)
              let
                  tag-str $ :label self
                  compute $ fn (k)
                    hint-fn $ Fn Number (-> Number)
                    &+ (&* (:weight self) k) (&str:count tag-str)
                compute factor
          :examples $ []
          :schema nil
        'eval-rich $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn eval-rich (d)
            &+ (.base-pts d) (.scaled-pts d 3)
          :examples $ []
          :schema $ quote $ Fn (Dyn RichScore) (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                tok $ Token :label (&str:concat |ru |by) :weight 10
                boxed $ dyn:box tok RichScore
                m $ &merge
                  &{} :f (fn (x) (hint-fn $ Fn Number (-> Number)) (&+ x 5))
                  &{} :g (fn (x) (hint-fn $ Fn Number (-> Number)) (&* x 2))
                from-map $ match (&map:get m :g)
                  (:some g) (g 6)
                  (:none) -100
              &+ (eval-rich boxed) from-map
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.super
"#;
    let perceus = compile_snapshot_to_perceus(
      snapshot,
      "demo.super",
      &[
        "BaseScore",
        "RichScore",
        "OtherTrait",
        "Token",
        "Token:BaseScore",
        "Token:OtherTrait",
        "Token:RichScore",
        "eval-rich",
        "main!",
      ],
    );
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.super".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit supertrait + impl lambda + merge lambda wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // base-pts (from BaseScore, NOT OtherTrait's 9999): 10 + 4 = 14
    // scaled-pts (via capturing closure inside defimpl): 10*3 + 4 = 34
    // map merge closure g(6): 12 => 14 + 34 + 12 = 60
    assert_eq!(metrics.result, 60.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "capturing lambda in trait impl, inherited dyn Trait dispatch, and &merge closures must leave 0 live_allocs"
    );
  }

  #[test]
  fn recursive_list_of_any_equality_and_callable_any_downcast_distinction() {
    let reg = TypeRegistry::default();
    let num = Arc::new(CalcitTypeAnnotation::Number);
    let plain_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: num.clone(),
      fn_kind: calcit_core::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
      runtime_arity: None,
      open_reason: Default::default(),
      guard: None,
      cases: Arc::new(vec![]),
    }));
    let variadic_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: num.clone(),
      fn_kind: calcit_core::calcit::SchemaKind::Fn,
      rest_type: Some(num.clone()),
      features: Arc::new(HashSet::new()),
      runtime_arity: None,
      open_reason: Default::default(),
      guard: None,
      cases: Arc::new(vec![]),
    }));
    let io_fn = CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: num,
      fn_kind: calcit_core::calcit::SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::from([EdnTag::new("io")])),
      runtime_arity: None,
      open_reason: Default::default(),
      guard: None,
      cases: Arc::new(vec![]),
    }));
    let k_plain = reg.monomorphized_type_key(&plain_fn, 0).expect("plain fn key");
    let k_var = reg.monomorphized_type_key(&variadic_fn, 0).expect("variadic fn key");
    let k_io = reg.monomorphized_type_key(&io_fn, 0).expect("io fn key");
    assert_ne!(k_plain, k_var, "Fn (-> Number) and Fn (& Number) (-> Number) must not collide");
    assert_ne!(k_plain, k_io, "effectful Fn (:features :io) must not collide with pure Fn");

    let _guard = program::lock_program_test_state();
    let snapshot = r#"{} (:package |wasm-perceus-recursive-any-eq)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.anyrec/main!) (:mode :native) (:reload-fn 'demo.anyrec/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.anyrec
    %{} 'FileEntry
      :defs $ {}
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                xs1 $ assert-type ([] (any:box 7) (any:box (&str:concat |ok |!))) (List Any)
                xs2 $ assert-type ([] (any:box 7) (any:box |ok!)) (List Any)
                xs3 $ assert-type ([] (any:box 8) (any:box |ok!)) (List Any)
                outer1 $ any:box xs1
                outer2 $ any:box xs2
                outer3 $ any:box xs3
                f-box $ any:box (fn () (hint-fn $ Fn (-> Number)) 21)
                fn-miss $ match (any:downcast f-box (Fn (& Number) (-> Number)))
                  (:some _) -100
                  (:none) 10
                fn-hit $ match (any:downcast f-box (Fn (-> Number)))
                  (:some f) (f)
                  (:none) -100
                eq1 $ if (&= outer1 outer2) 5 0
                eq2 $ if (not (&= outer2 outer3)) 6 0
              &+ fn-miss (&+ fn-hit (&+ eq1 eq2))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.anyrec
"#;
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.anyrec", &["main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.anyrec".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit recursive List<Any> equality Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // 10 + 21 + 5 + 6 = 42
    assert_eq!(metrics.result, 42.0);
    assert_eq!(metrics.live_allocs, 0, "recursive Any<List<Any>> equality must leave 0 live_allocs");
  }

  #[test]
  fn str_replace_linear_unicode_trim_f64_scientific_and_general_pow_zero_leaks() {
    let _guard = program::lock_program_test_state();
    let snapshot = "{}\n  :package |wasm-perceus-str-math\n  :entries $ {} $ :default\n    {} (:description |) (:init-fn 'demo.sm/main!) (:mode :native) (:reload-fn 'demo.sm/main!)\n      :feature-policy $ {}\n      :modules $ []\n      :type-slots $ {}\n  :files $ {} $ 'demo.sm\n    %{} 'FileEntry\n      :defs $ {}\n        'main! $ %{} 'CodeEntry (:doc |)\n          :code $ quote $ defn main! ()\n            let\n                replaced $ &str:replace |a--b--c--d |-- |+\n                untouched $ &str:replace (&str:concat |he |llo) |zzz |!\n                trimmed $ trim \"|\u{3000}\u{00A0}\u{2003}core\u{202F}\u{3000}\\n\"\n                big-s $ &str 100000000000000000000.0\n                tiny-s $ &str 0.0000000001\n                root4 $ pow 16 0.25\n                cube-rt $ round (pow 27 (/ 1 3))\n                huge-pow $ pow 2 100000000000000000000.0\n                s-ok $ if (and (&= replaced |a+b+c+d) (and (&= untouched |hello) (&= trimmed |core))) 10 0\n                fmt-ok $ if (and (&= big-s |1e20) (&= tiny-s |1e-10)) 20 0\n                inf-ok $ if (&= (&str huge-pow) |inf) 7 0\n              &+ root4 (&+ cube-rt (&+ s-ok (&+ fmt-ok inf-ok)))\n          :examples $ []\n          :schema $ quote $ Fn (-> Number)\n      :ns $ %{} 'NsEntry (:doc |)\n        :code $ quote $ ns demo.sm\n";
    let perceus = compile_snapshot_to_perceus(snapshot, "demo.sm", &["main!"]);
    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.sm".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit str/math Perceus wasm");

    let metrics = run_wasm_main_f64(&wasm);
    // 2 + 3 + 10 + 20 + 7 = 42
    assert_eq!(metrics.result, 42.0);
    assert_eq!(
      metrics.live_allocs, 0,
      "replace, Unicode trim, &str, and pow must leave 0 live_allocs"
    );
  }

  #[test]
  fn alloc_reuse_runtime_guard_rejects_undersized_cell_without_memory_corruption() {
    let _guard = program::lock_program_test_state();
    // Compile SmallMsg (16B) and BigMsg (40B), then rewrite `upgrade` in Perceus IR to
    // force `DropReuse(SmallMsg) -> ReuseAlloc(BigMsg)` so `$alloc_reuse`'s runtime
    // byte-capacity guard (`16 != 40` -> `$free(reuse_ptr)` + `$alloc(40)`) is exercised directly!
    let snapshot = r#"{} (:package |wasm-perceus-reuse-guard)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.guard/main!) (:mode :native) (:reload-fn 'demo.guard/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'demo.guard
    %{} 'FileEntry
      :defs $ {}
        'SmallMsg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum SmallMsg (:ping)
          :examples $ []
          :schema nil
        'BigMsg $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defenum BigMsg (:triple Number Number Number)
          :examples $ []
          :schema nil
        'upgrade $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn upgrade (s)
            BigMsg :triple 10 20 12
          :examples $ []
          :schema $ quote $ Fn SmallMsg (-> BigMsg)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                s $ SmallMsg :ping
                sentinel $ SmallMsg :ping
                b $ upgrade s
                sentinel-ok $ match sentinel
                  (:ping) 0
              match b
                (:triple x y z) (&+ sentinel-ok (&+ x (&+ y z)))
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.guard
"#;
    let mut perceus = compile_snapshot_to_perceus(snapshot, "demo.guard", &["SmallMsg", "BigMsg", "upgrade", "main!"]);
    {
      let upg_def = perceus
        .modules
        .get_mut("demo.guard")
        .and_then(|m| m.defs.get_mut("upgrade"))
        .expect("upgrade def");
      let PerceusDefKind::Function(upg_fn) = &mut upg_def.kind else {
        panic!("expected Function");
      };
      let s_param = upg_fn.params[0].clone();
      // Replace `Drop(s, EnumConstruct(BigMsg::triple(...)))` with `DropReuse(s, tok0, ReuseAlloc(tok0, BigMsg::triple(...)))`.
      let orig = upg_fn.body.pop().expect("upgrade body");
      let PerceusExprKind::Drop { body: inner, .. } = orig.kind else {
        panic!("expected entry Drop on unused `s`, got {:?}", orig.kind);
      };
      let big_ty = inner.ty.clone();
      let PerceusExprKind::EnumConstruct {
        enum_def,
        variant,
        variant_index,
        payloads,
      } = inner.kind
      else {
        panic!("expected EnumConstruct");
      };
      let tok = ReuseToken(0);
      let forced_reuse = PerceusExpr {
        ty: big_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        kind: PerceusExprKind::DropReuse {
          local: s_param.local(),
          ty: s_param.ty,
          token: tok,
          body: Box::new(PerceusExpr {
            ty: big_ty.clone(),
            ownership: RcOwnershipClass::HeapManaged,
            kind: PerceusExprKind::ReuseAlloc {
              token: tok,
              layout: ReuseLayout::Enum {
                enum_def: enum_def.clone(),
                variant: variant.clone(),
                variant_index,
                ty: big_ty,
              },
              kind: ReuseAllocKind::EnumConstruct {
                enum_def,
                variant,
                variant_index,
                payloads,
              },
            },
          }),
        },
      };
      upg_fn.body.push(forced_reuse);
    }
    verify_perceus_program(&perceus).expect("forced DropReuse -> ReuseAlloc program must still pass Perceus ownership verifier");

    let wasm = emit_perceus_program_to_wasm(
      &perceus,
      &PerceusWasmOptions {
        entry: Some(("demo.guard".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit forced reuse guard wasm");

    let metrics = run_wasm_main_f64(&wasm);
    assert_eq!(
      metrics.result, 42.0,
      "sentinel adjacent to 16B cell must remain uncorrupted when BigMsg allocates 40B"
    );
    assert_eq!(metrics.reuse_hits, 0, "mismatched 16B -> 40B reuse must NOT record a reuse hit");
    assert_eq!(
      metrics.live_allocs, 0,
      "mismatched 16B shell must be freed cleanly without leaking live_allocs"
    );
  }
}
