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
use std::sync::{Arc, LazyLock};

use calcit_core::calcit::{
  CORE_NS, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitNumericRefinement, CalcitProc, CalcitStructDef, CalcitTrait,
  CalcitTypeAnnotation, type_annotation::resolve_type_def_from_code,
};
use calcit_core::perceus_rc::{
  PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusLocal, PerceusMatchPattern, PerceusParam, PerceusProgram,
  RcOwnershipClass, ReuseAllocKind, ReuseLayout, ReuseToken, classify_ownership as raw_classify_ownership, lower_perceus_program,
  verify_perceus_program,
};
use calcit_core::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern, TypedParam,
  TypedProgram, TypedTypeValue,
};
use cirru_edn::{Edn, EdnTag};
use wasm_encoder::{
  BlockType, CodeSection, ConstExpr, DataSection, ElementMode, ElementSection, ElementSegment, Elements, EntityType, ExportKind,
  ExportSection, Function, FunctionSection, GlobalSection, GlobalType, Ieee32, Ieee64, ImportSection, Instruction, MemArg,
  MemorySection, MemoryType, Module, RefType, StartSection, TableSection, TableType, TypeSection, ValType,
};

mod builtins;
mod collections;
mod expr;
mod numeric;
mod prepare;
mod rc_runtime;
mod types_layout;

#[cfg(test)]
mod tests;

use numeric::{NativeCmpOp, NativeNumericKind};
use prepare::*;
use rc_runtime::*;
use types_layout::*;
pub(crate) use types_layout::{
  ANY_KIND_AND_SIZE, BOXED_EXISTENTIAL_BYTES, DESC_ANY, DESC_BUFFER, DESC_CIRRU_QUOTE, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_MAP_HH,
  DESC_MAP_HS, DESC_MAP_SH, DESC_MAP_SS, DESC_REF_HEAP, DESC_REF_SCALAR, DESC_SET_HEAP, DESC_SET_SCALAR, DESC_STRING, DESC_SYMBOL,
  DYN_TAG_COUNT_ADDR, DYN_TAG_HEAD_ADDR, EnumLayout, FN_ALLOC, FN_DISPATCH_EQ_BORROW, FN_DISPATCH_HASH_BORROW, FN_F64_TO_STR, FN_FREE,
  FN_HAMT_COLLECT_ENTRIES, FN_HAMT_FIRST_ENTRY, FN_HAMT_ITER_INIT, FN_HAMT_ITER_NEXT, FN_HAMT_MAP_ASSOC, FN_HAMT_MAP_DISSOC,
  FN_HAMT_MAP_EQ, FN_HAMT_MAP_GET, FN_HAMT_MAP_HASH, FN_HAMT_SET_CONTAINS, FN_HAMT_SET_EQ, FN_HAMT_SET_EXCLUDE, FN_HAMT_SET_HASH,
  FN_HAMT_SET_INCLUDE, FN_HAMT_VAL_HASH, FN_LIST_PREPARE_APPEND, FN_RC_DROP, FN_RC_DUP, FN_STR_EQ_BORROW, FN_STR_FROM_RODATA,
  FREE_LIST_MAX_BYTES, GLOBAL_LIVE_ALLOCS, HAMT_MODE_HEAP, HAMT_MODE_STR, HAMT_MODE_TAG, HEAP_BASE, LARGE_BLOCK_SIZE_TAG,
  LocalEffTypeMap, MIN_ALLOC_BYTES, StructLayout, TypeRegistry, UserFnInfo, classify_ownership, compute_header_size_tag,
  effective_ownership, extract_applied_type_args, extract_list_elem_type, extract_map_kv_types, extract_set_elem_type, hamt_map_flags,
  hamt_slot_mode, map_desc_id, mem_f64, mem_i32, mem_i64, mem_u8, resolve_effective_expr_type, resolve_enum_variant_payload_type,
  resolve_union_def, unwrap_schema_alias, wasm_val_type,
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
  /// (and invoke from `"_start"` / `wasi:cli/run` / `wasi:http/incoming-handler` when `wasi` is enabled).
  pub entry: Option<(String, String)>,
  /// Initial linear memory size in 64 KiB pages (defaults to 16 pages = 1 MiB).
  pub initial_memory_pages: Option<u64>,
  /// Emit a WASI command/HTTP module (`Preview 1` when `boundary == Native`, Component Model when `boundary == Component`).
  pub wasi: bool,
  /// Target ABI boundary (`Native` or `Component`).
  pub boundary: crate::WasmBoundary,
  /// Target WASI world (`Command`, `Http`, or `Realtime`).
  pub world: crate::WasiWorld,
  /// Target WASI 0.2.x version for `--world http` (`0.2.0` .. `0.2.12`, default `0.2.12`).
  pub wasi_version: crate::Wasi02Version,
  /// When true on `boundary == Component`, emit the pre-packaging core WASM module instead of wrapping as a Component.
  pub emit_core: bool,
  /// Snapshot-owned namespaces belonging to the active entry package (used for `--world realtime` scoping).
  pub entry_package_namespaces: Option<HashSet<String>>,
}

/// Lower a verified [`TypedProgram`] through Perceus RC insertion and ownership
/// verification, then compile it into a standalone linear-memory WebAssembly module.
pub fn emit_perceus_wasm_module(program: &TypedProgram, options: &PerceusWasmOptions) -> Result<Vec<u8>, PerceusCodegenError> {
  let mut scoped = scope_realtime_foreign_exports_and_imports(program, options);
  fold_static_enum_matches_in_typed_program(&mut scoped);
  let _ = calcit_core::typed_ir_opt::optimize_typed_program(&mut scoped);
  if options.wasi && options.world == crate::WasiWorld::Http {
    prune_unreachable_http_functions(&mut scoped, options);
  }
  let prepared = prepare_typed_program_for_perceus(&scoped)?;
  if cfg!(debug_assertions) || std::env::var("CALCIT_LINT_CORE").is_ok_and(|v| v == "1") {
    verify_prepared_typed_program(&prepared)?;
  }
  let perceus = lower_perceus_program(&prepared);
  if let Err(errors) = verify_perceus_program(&perceus) {
    let summary = errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
    return Err(PerceusCodegenError::new("perceus-verify", summary));
  }
  emit_perceus_program_to_wasm(&perceus, options)
}

fn is_expected_perceus_post_prepare_lint_exception(err: &calcit_core::typed_ir_lint::CoreLintError) -> bool {
  use calcit_core::typed_ir_lint::CoreLintErrorKind;
  match err.kind {
    // `prepare::variadic::canonicalize_variadic_fn_types_in_program` lowers `AnyDowncast.target_ty`
    // from `fn<(...T)->R>` to `fn<(list<T>)->R>` while intentionally preserving the surface `type_key`
    // so runtime `any:box` / `any:downcast` type-hash matching stays consistent.
    CoreLintErrorKind::InvalidAnyOp => {
      err.message.contains("`any:downcast` type_key") && err.message.contains("disagrees with target canonical key")
    }
    // `encode-map-as` synthesizes `map<:tag,:encoded-data>` which Perceus represents identically
    // to `map<:tag,'calcit.core/EdnValue>`.
    CoreLintErrorKind::TypeMismatch => err.message.contains(":encoded-data") && err.message.contains("EdnValue"),
    // Pulled-in `calcit.core/` stdlib helpers (e.g. `&list:apply$mono$...`, `filter-not$mono$...`)
    // rely on Perceus `LocalEffTypeMap` rather than pre-prepare user-module Dynamic prohibition.
    CoreLintErrorKind::DynamicLeakage => err.owner.starts_with("calcit.core/"),
    _ => false,
  }
}

fn verify_prepared_typed_program(prepared: &TypedProgram) -> Result<(), PerceusCodegenError> {
  let (_, errors) = calcit_core::typed_ir_lint::lint_typed_program(prepared);
  let unexpected: Vec<_> = errors
    .into_iter()
    .filter(|err| !is_expected_perceus_post_prepare_lint_exception(err))
    .collect();
  if !unexpected.is_empty() {
    let summary = unexpected.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
    return Err(PerceusCodegenError::new("post-prepare-core-lint", summary));
  }
  Ok(())
}

pub(crate) fn intern_wasm_sig(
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
  let mut codec_plan = crate::perceus_codecs::prepare_codecs_for_program(program, &mut registry)?;
  let mut comp_plan = crate::perceus_component::prepare_component_for_program(program, options, &mut registry)?;

  // Collect all compilable top-level functions in deterministic order.
  let mut fn_entries: Vec<(String, String, &PerceusFn)> = Vec::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let PerceusDefKind::Function(perceus_fn) = &def.kind {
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

  let native_wasi = options.wasi && options.boundary == crate::WasmBoundary::Native;
  let mut next_import_idx: u32 = 0;
  let mut io_log_line_idx: Option<u32> = None;
  let mut raw_wasm_imports: HashMap<(String, String), u32> = HashMap::new();
  let mut imported_fn_names: Vec<(u32, String)> = Vec::new();
  if options.boundary == crate::WasmBoundary::Component {
    next_import_idx = comp_plan.register_host_imports(&mut type_sec, &mut sig_cache, &mut import_sec);
    imported_fn_names.extend(comp_plan.host_import_names());
  } else {
    let mut reg_p1 = |import_sec: &mut ImportSection, next_idx: &mut u32, name: &str, sig: u32| -> u32 {
      import_sec.import("wasi_snapshot_preview1", name, EntityType::Function(sig));
      let idx = *next_idx;
      *next_idx += 1;
      imported_fn_names.push((idx, format!("wasi_snapshot_preview1#{name}")));
      idx
    };
    if native_wasi {
      let fd_write_sig = intern_wasm_sig(
        &mut type_sec,
        &mut sig_cache,
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      );
      let _ = reg_p1(&mut import_sec, &mut next_import_idx, "fd_write", fd_write_sig);
      if comp_plan.uses_preview1_quit {
        let proc_exit_sig = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![ValType::I32], vec![]);
        let _ = reg_p1(&mut import_sec, &mut next_import_idx, "proc_exit", proc_exit_sig);
      }
      if comp_plan.uses_preview1_clock {
        let clock_sig = intern_wasm_sig(
          &mut type_sec,
          &mut sig_cache,
          vec![ValType::I32, ValType::I64, ValType::I32],
          vec![ValType::I32],
        );
        comp_plan.preview1_clock_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "clock_time_get", clock_sig));
      }
      if comp_plan.uses_preview1_random {
        let rand_sig = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![ValType::I32, ValType::I32], vec![ValType::I32]);
        comp_plan.preview1_random_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "random_get", rand_sig));
      }
      if comp_plan.uses_preview1_poll {
        let poll_sig = intern_wasm_sig(
          &mut type_sec,
          &mut sig_cache,
          vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        );
        comp_plan.preview1_poll_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "poll_oneoff", poll_sig));
      }
      if comp_plan.uses_preview1_args {
        let sig2 = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![ValType::I32, ValType::I32], vec![ValType::I32]);
        comp_plan.preview1_args_sizes_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "args_sizes_get", sig2));
        comp_plan.preview1_args_get_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "args_get", sig2));
      }
      if comp_plan.uses_preview1_env {
        let sig2 = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![ValType::I32, ValType::I32], vec![ValType::I32]);
        comp_plan.preview1_environ_sizes_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "environ_sizes_get", sig2));
        comp_plan.preview1_environ_get_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "environ_get", sig2));
      }
      if comp_plan.uses_preview1_fs_read || comp_plan.uses_preview1_fs_write || comp_plan.uses_preview1_fs_read_dir {
        let sig2 = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![ValType::I32, ValType::I32], vec![ValType::I32]);
        comp_plan.preview1_prestat_get_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "fd_prestat_get", sig2));
        let sig3 = intern_wasm_sig(
          &mut type_sec,
          &mut sig_cache,
          vec![ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        );
        comp_plan.preview1_prestat_dir_name_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "fd_prestat_dir_name", sig3));
        let path_open_sig = intern_wasm_sig(
          &mut type_sec,
          &mut sig_cache,
          vec![
            ValType::I32,
            ValType::I32,
            ValType::I32,
            ValType::I32,
            ValType::I32,
            ValType::I64,
            ValType::I64,
            ValType::I32,
            ValType::I32,
          ],
          vec![ValType::I32],
        );
        comp_plan.preview1_path_open_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "path_open", path_open_sig));
        if comp_plan.uses_preview1_fs_read {
          comp_plan.preview1_fd_filestat_get_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "fd_filestat_get", sig2));
          let read_sig = intern_wasm_sig(
            &mut type_sec,
            &mut sig_cache,
            vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
          );
          comp_plan.preview1_fd_read_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "fd_read", read_sig));
        }
        if comp_plan.uses_preview1_fs_read_dir {
          let readdir_sig = intern_wasm_sig(
            &mut type_sec,
            &mut sig_cache,
            vec![ValType::I32, ValType::I32, ValType::I32, ValType::I64, ValType::I32],
            vec![ValType::I32],
          );
          comp_plan.preview1_fd_readdir_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "fd_readdir", readdir_sig));
        }
        let close_sig = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![ValType::I32], vec![ValType::I32]);
        comp_plan.preview1_fd_close_idx = Some(reg_p1(&mut import_sec, &mut next_import_idx, "fd_close", close_sig));
      }
    } else if registry.uses_stdio_line {
      let log_sig = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![ValType::I32, ValType::I32], vec![ValType::I32]);
      import_sec.import("io", "log_line", EntityType::Function(log_sig));
      io_log_line_idx = Some(next_import_idx);
      imported_fn_names.push((next_import_idx, "io#log_line".to_owned()));
      next_import_idx += 1;
    }

    for (ns, def_name, perceus_fn) in &fn_entries {
      if let TypedExportKind::WasmImport { module, symbol } = &perceus_fn.export_kind {
        let param_types: Vec<ValType> = perceus_fn.params.iter().map(|p| wasm_val_type(p.ty.as_ref())).collect();
        let ret_type = wasm_val_type(perceus_fn.return_ty.as_ref());
        let sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, param_types, vec![ret_type]);
        import_sec.import(module, symbol, EntityType::Function(sig_idx));
        raw_wasm_imports.insert((ns.clone(), def_name.clone()), next_import_idx);
        imported_fn_names.push((next_import_idx, format!("{module}#{symbol}")));
        next_import_idx += 1;
      }
    }
  }
  let import_offset: u32 = next_import_idx;

  // Runtime function indices (fixed 0-based slots 0..RUNTIME_FN_COUNT, shifted by `import_offset` in WASM):
  let rt_sigs = [
    (vec![ValType::I32], vec![ValType::I32]),                                           // 0: $alloc
    (vec![ValType::I32], vec![]),                                                       // 1: $free
    (vec![ValType::I32], vec![]),                                                       // 2: $rc_dup
    (vec![ValType::I32], vec![]),                                                       // 3: $rc_drop_children
    (vec![ValType::I32], vec![]),                                                       // 4: $rc_drop
    (vec![ValType::I32], vec![ValType::I32]),                                           // 5: $rc_drop_reuse
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 6: $alloc_reuse
    (vec![], vec![ValType::I32]),                                                       // 7: $__perceus_live_allocs
    (vec![], vec![ValType::I32]),                                                       // 8: $__perceus_total_allocs
    (vec![], vec![ValType::I32]),                                                       // 9: $__perceus_reuse_hits
    (vec![], vec![ValType::I32]),                                                       // 10: $__perceus_heap_ptr
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 11: $str_from_rodata
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 12: $str_concat
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 13: $str_eq_borrow
    (vec![ValType::I32], vec![ValType::F64]),                                           // 14: $str_char_count
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 15: $list_prepare_append
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 16: $list_prepare_prepend
    (vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]),               // 17: $list_remove_at
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 18: $str_char_to_byte
    (vec![ValType::F64], vec![ValType::I32]),                                           // 19: $f64_to_str
    (vec![ValType::F64, ValType::F64], vec![ValType::F64]),                             // 20: $pow_f64
    (vec![ValType::I32, ValType::I32, ValType::I32], vec![]),                           // 21: $wasi_write_all
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 22: $any_eq_borrow
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 23: $dispatch_eq_borrow
    (vec![ValType::I32], vec![ValType::I32]),                                           // 24: $dispatch_hash_borrow
    (vec![ValType::F64], vec![ValType::F64]),                                           // 25: $sin_f64
    (vec![ValType::F64], vec![ValType::F64]),                                           // 26: $cos_f64
    (vec![], vec![]),                                                                   // 27: $list_bounds_trap
    (vec![ValType::I64, ValType::I32, ValType::I64, ValType::I32], vec![ValType::I32]), // 28: $hamt_val_eq
    (vec![ValType::I64, ValType::I32], vec![ValType::I32]),                             // 29: $hamt_val_hash
    (
      vec![ValType::I32, ValType::I32, ValType::I64, ValType::I32, ValType::I32],
      vec![ValType::I32],
    ), // 30: $hamt_find_entry
    (vec![ValType::I32, ValType::I64, ValType::I32, ValType::I32], vec![ValType::I32]), // 31: $hamt_map_get
    (vec![ValType::I32, ValType::I64, ValType::I32, ValType::I32], vec![ValType::I32]), // 32: $hamt_set_contains
    (
      vec![
        ValType::I32,
        ValType::I32,
        ValType::I64,
        ValType::I64,
        ValType::I32,
        ValType::I32,
        ValType::I64,
        ValType::I64,
        ValType::I32,
        ValType::I32,
      ],
      vec![ValType::I32],
    ), // 33: $hamt_put_two
    (
      vec![
        ValType::I32,
        ValType::I32,
        ValType::I32,
        ValType::I32,
        ValType::I64,
        ValType::I64,
        ValType::I32,
        ValType::I32,
      ],
      vec![ValType::I32, ValType::I32],
    ), // 34: $hamt_put_node
    (
      vec![
        ValType::I32,
        ValType::I32,
        ValType::I64,
        ValType::I64,
        ValType::I32,
        ValType::I32,
        ValType::I32,
      ],
      vec![ValType::I32],
    ), // 35: $hamt_map_assoc
    (
      vec![ValType::I32, ValType::I32, ValType::I64, ValType::I32, ValType::I32, ValType::I32],
      vec![ValType::I32],
    ), // 36: $hamt_set_include
    (
      vec![ValType::I32, ValType::I32, ValType::I32, ValType::I64, ValType::I32, ValType::I32],
      vec![ValType::I32, ValType::I32],
    ), // 37: $hamt_del_node
    (vec![ValType::I32, ValType::I64, ValType::I32, ValType::I32], vec![ValType::I32]), // 38: $hamt_map_dissoc
    (vec![ValType::I32, ValType::I64, ValType::I32, ValType::I32], vec![ValType::I32]), // 39: $hamt_set_exclude
    (vec![ValType::I32], vec![ValType::I32]),                                           // 40: $hamt_iter_init
    (vec![ValType::I32], vec![ValType::I32]),                                           // 41: $hamt_iter_next
    (vec![ValType::I32], vec![ValType::I32]),                                           // 42: $hamt_collect_entries
    (vec![ValType::I32], vec![ValType::I32]),                                           // 43: $hamt_first_entry
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 44: $hamt_set_eq
    (vec![ValType::I32, ValType::I32], vec![ValType::I32]),                             // 45: $hamt_map_eq
    (vec![ValType::I32], vec![ValType::I32]),                                           // 46: $hamt_set_hash
    (vec![ValType::I32], vec![ValType::I32]),                                           // 47: $hamt_map_hash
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
    let borrowed_heap_params: Vec<bool> = perceus_fn
      .params
      .iter()
      .map(|p| p.ownership.is_heap_managed() && p.param_ownership.is_borrowed())
      .collect();
    let ret_type = wasm_val_type(perceus_fn.return_ty.as_ref());
    let sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, param_types.clone(), vec![ret_type]);
    func_sec.function(sig_idx);
    user_fn_map.insert(
      (ns.clone(), def_name.clone()),
      UserFnInfo {
        func_idx,
        param_types,
        borrowed_heap_params,
        ret_type,
      },
    );
  }

  let i64_worker_base = user_fn_base + (fn_entries.len() as u32);
  let mut i64_workers: Vec<(String, String, &PerceusFn, numeric::I64RecursiveWorkerPlan, u32)> = Vec::new();
  let mut i64_worker_map: HashMap<(String, String), (u32, numeric::I64RecursiveWorkerPlan)> = HashMap::new();
  for (ns, def_name, perceus_fn) in &fn_entries {
    if let Some(plan) = numeric::analyze_i64_recursive_worker(ns, def_name, perceus_fn) {
      let worker_func_idx = i64_worker_base + (i64_workers.len() as u32);
      let sig_idx = intern_wasm_sig(
        &mut type_sec,
        &mut sig_cache,
        vec![ValType::I64; perceus_fn.params.len()],
        vec![ValType::I64],
      );
      func_sec.function(sig_idx);
      i64_worker_map.insert((ns.clone(), def_name.clone()), (worker_func_idx, plan.clone()));
      i64_workers.push((ns.clone(), def_name.clone(), *perceus_fn, plan, worker_func_idx));
    }
  }
  let fn_return_safe_int_bounds = numeric::compute_fn_return_safe_int_bounds(&fn_entries);

  let impl_fn_base = i64_worker_base + (i64_workers.len() as u32);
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
      borrowed_heap_params: vec![false; impl_entry.param_types.len()],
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

  let global_ref_fns_info: Option<(u32, u32)> = if !registry.global_refs.is_empty() {
    let base_idx = trampoline_func_base + (registry.dyn_trampolines.len() as u32);
    let unit_sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![], vec![]);
    func_sec.function(unit_sig_idx); // $__perceus_init_globals
    func_sec.function(unit_sig_idx); // $__perceus_drop_globals
    Some((base_idx, base_idx + 1))
  } else {
    None
  };
  let post_global_ref_base =
    trampoline_func_base + (registry.dyn_trampolines.len() as u32) + if global_ref_fns_info.is_some() { 2 } else { 0 };
  let mut next_extra_func_idx = post_global_ref_base;
  next_extra_func_idx = codec_plan.register_functions(
    &mut type_sec,
    &mut sig_cache,
    &mut func_sec,
    next_extra_func_idx,
    GLOBAL_NUMBER_STACK,
  )?;
  let rodata_base = HEAP_BASE.max((codec_plan.number_runtime_end() + 7) & !7);
  for (address, _) in registry.string_pool.values_mut() {
    *address += rodata_base - HEAP_BASE;
  }
  registry.global_ref_base = rodata_base + (((registry.rodata.len() as i32) + 7) & !7);
  let comp_global_base = 6 + u32::from(!codec_plan.number_format_data.is_empty());
  comp_plan.assign_globals(comp_global_base);
  next_extra_func_idx = comp_plan.register_functions(
    &mut type_sec,
    &mut sig_cache,
    &mut func_sec,
    next_extra_func_idx,
    &user_fn_map,
    &fn_entries,
    options,
  )?;

  let wasi_start_info: Option<(u32, u32, bool)> = if native_wasi {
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
          "E_WASM_TARGET: WASI command entry `{entry_ns}/{entry_def}` must take 0 arguments, got {}",
          info.param_types.len()
        ),
      ));
    }
    let entry_ret_is_heap = fn_entries
      .iter()
      .find(|(n, d, _)| n == entry_ns && d == entry_def)
      .is_some_and(|(_, _, pf)| classify_ownership(pf.return_ty.as_ref()).is_heap_managed());
    let start_func_idx = next_extra_func_idx;
    let start_sig_idx = intern_wasm_sig(&mut type_sec, &mut sig_cache, vec![], vec![]);
    func_sec.function(start_sig_idx);
    Some((start_func_idx, info.func_idx, entry_ret_is_heap))
  } else {
    None
  };

  let packed_bool_plan = collections::list_builder::analyze_packed_bool_program(&fn_entries, &HashSet::new(), &registry);

  let compile_env = CompileEnv {
    registry: &registry,
    user_fns: &user_fn_map,
    impl_fns: &impl_fn_infos,
    fn_return_safe_int_bounds: &fn_return_safe_int_bounds,
    packed_bool_plan: &packed_bool_plan,
    import_offset,
    wasi: options.wasi,
    boundary: options.boundary,
    codecs: &codec_plan,
    component: &comp_plan,
    io_log_line_idx,
    init_globals_func_idx: global_ref_fns_info.map(|(init_idx, _)| init_idx),
  };

  // Emit runtime function bodies (0..RUNTIME_FN_COUNT).
  emit_rt_fn(&mut code_sec, build_rt_alloc(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_free(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_rc_dup(), import_offset);
  code_sec.function(&build_rt_rc_drop_children(&registry, &comp_plan.resource_drop_hooks, import_offset));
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
  emit_rt_fn(&mut code_sec, build_rt_list_remove_at(), import_offset);
  code_sec.function(&build_rt_str_char_to_byte());
  emit_rt_fn(&mut code_sec, build_rt_f64_to_str(codec_plan.number_format_idx), import_offset);
  code_sec.function(&build_rt_pow_f64());
  code_sec.function(&build_rt_wasi_write_all(native_wasi));
  let any_eq_fn = build_rt_any_eq_borrow(&compile_env, &mut type_sec, &mut sig_cache)?;
  code_sec.function(&any_eq_fn);
  let dispatch_eq_fn = build_rt_dispatch_eq_borrow(&compile_env, &mut type_sec, &mut sig_cache)?;
  code_sec.function(&dispatch_eq_fn);
  let dispatch_hash_fn = build_rt_dispatch_hash_borrow(&compile_env, &mut type_sec, &mut sig_cache)?;
  code_sec.function(&dispatch_hash_fn);
  code_sec.function(&build_rt_trig_f64(false));
  code_sec.function(&build_rt_trig_f64(true));
  {
    let mut trap_fn = Function::new([]);
    trap_fn.instruction(&Instruction::Unreachable);
    trap_fn.instruction(&Instruction::End);
    code_sec.function(&trap_fn);
  }
  emit_rt_fn(&mut code_sec, build_rt_hamt_val_eq(&registry), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_val_hash(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_find_entry(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_map_get(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_set_contains(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_put_two(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_put_node(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_map_assoc(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_set_include(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_del_node(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_map_dissoc(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_set_exclude(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_iter_init(), import_offset);
  code_sec.function(&build_rt_hamt_iter_next());
  emit_rt_fn(&mut code_sec, build_rt_hamt_collect_entries(), import_offset);
  code_sec.function(&build_rt_hamt_first_entry());
  emit_rt_fn(&mut code_sec, build_rt_hamt_set_eq(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_map_eq(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_set_hash(), import_offset);
  emit_rt_fn(&mut code_sec, build_rt_hamt_map_hash(), import_offset);

  // Emit user function bodies (including Perceus RC / Canonical ABI wrappers for `defwasm-import`).
  for (ns, def_name, perceus_fn) in &fn_entries {
    if options.boundary == crate::WasmBoundary::Component && matches!(perceus_fn.export_kind, TypedExportKind::WasmImport { .. }) {
      let owner = format!("{ns}/{def_name}");
      let wasm_fn = comp_plan.build_wasm_import_wrapper_fn(&owner, perceus_fn, &compile_env, &mut type_sec, &mut sig_cache)?;
      code_sec.function(&wasm_fn);
    } else if let Some(&raw_import_idx) = raw_wasm_imports.get(&(ns.clone(), def_name.clone())) {
      let ret_ty = wasm_val_type(perceus_fn.return_ty.as_ref());
      let mut wf = Function::new([(1, ret_ty)]);
      for i in 0..perceus_fn.params.len() {
        wf.instruction(&Instruction::LocalGet(i as u32));
      }
      wf.instruction(&Instruction::Call(raw_import_idx));
      let ret_local = perceus_fn.params.len() as u32;
      wf.instruction(&Instruction::LocalSet(ret_local));
      for (i, p) in perceus_fn.params.iter().enumerate() {
        if classify_ownership(p.ty.as_ref()).is_heap_managed() && wasm_val_type(p.ty.as_ref()) == ValType::I32 {
          wf.instruction(&Instruction::LocalGet(i as u32));
          wf.instruction(&Instruction::Call(import_offset + FN_RC_DROP));
        }
      }
      wf.instruction(&Instruction::LocalGet(ret_local));
      wf.instruction(&Instruction::End);
      code_sec.function(&wf);
    } else {
      let owner = format!("{ns}/{def_name}");
      let i64_worker = i64_worker_map.get(&(ns.clone(), def_name.clone())).map(|(idx, plan)| (*idx, plan));
      let fn_key = (ns.clone(), def_name.clone());
      let wasm_fn = compile_perceus_fn(
        &owner,
        Some(&fn_key),
        perceus_fn,
        i64_worker,
        &compile_env,
        &mut type_sec,
        &mut sig_cache,
      )?;
      code_sec.function(&wasm_fn);
    }
  }

  // Emit companion `$f$i64` unboxed `i64` workers for pure self-recursive scalar functions.
  for (ns, def_name, perceus_fn, _, worker_func_idx) in &i64_workers {
    let worker_fn = numeric::compile_i64_recursive_worker(ns, def_name, perceus_fn, *worker_func_idx);
    code_sec.function(&worker_fn);
  }

  // Emit trait impl method bodies.
  for impl_entry in &registry.impl_method_fns {
    let wasm_fn = compile_perceus_fn(
      &impl_entry.owner,
      None,
      &impl_entry.func,
      None,
      &compile_env,
      &mut type_sec,
      &mut sig_cache,
    )?;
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
    let wasm_fn = build_dyn_vtable_trampoline(tramp, &compile_env, &mut type_sec, &mut sig_cache)?;
    code_sec.function(&wasm_fn);
  }

  if global_ref_fns_info.is_some() {
    let init_fn = build_global_refs_init_fn(&compile_env, &mut type_sec, &mut sig_cache)?;
    code_sec.function(&init_fn);
    let drop_fn = build_global_refs_drop_fn(&registry, import_offset);
    code_sec.function(&drop_fn);
  }

  codec_plan.emit_functions(&compile_env, &mut type_sec, &mut sig_cache, &mut code_sec)?;
  comp_plan.emit_functions(&compile_env, &mut type_sec, &mut sig_cache, &mut code_sec, options)?;

  if let Some((_, entry_func_idx, entry_ret_is_heap)) = wasi_start_info {
    let mut start_fn = Function::new([]);
    if let Some((init_idx, _)) = global_ref_fns_info {
      start_fn.instruction(&Instruction::Call(init_idx));
    }
    start_fn.instruction(&Instruction::Call(entry_func_idx));
    if entry_ret_is_heap {
      start_fn.instruction(&Instruction::Call(import_offset + FN_RC_DROP));
    } else {
      start_fn.instruction(&Instruction::Drop);
    }
    start_fn.instruction(&Instruction::End);
    code_sec.function(&start_fn);
  }

  // Static rodata lives after the used runtime regions, before the global reference cells,
  // followed by 16-byte static module `defref` cells up to `heap_start`.
  let heap_start = registry.global_ref_base + (registry.global_refs.len() as i32) * MIN_ALLOC_BYTES;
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

  // Global section: $heap_ptr, $live_allocs, $total_allocs, $reuse_hits, $large_free_finger, $refs_inited.
  let mut global_sec = GlobalSection::new();
  global_sec.global(
    GlobalType {
      val_type: ValType::I32,
      mutable: true,
      shared: false,
    },
    &ConstExpr::i32_const(heap_start),
  );
  for _ in 0..5 {
    global_sec.global(
      GlobalType {
        val_type: ValType::I32,
        mutable: true,
        shared: false,
      },
      &ConstExpr::i32_const(0),
    );
  }

  if !codec_plan.number_format_data.is_empty() {
    global_sec.global(
      GlobalType {
        val_type: ValType::I32,
        mutable: true,
        shared: false,
      },
      &ConstExpr::i32_const(crate::number_format::NUMBER_STACK_TOP),
    );
  }
  for _ in 0..comp_plan.extra_i32_globals_count() {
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
    ("__perceus_str_new", import_offset + FN_STR_FROM_RODATA),
  ];
  for (name, idx) in rt_exports {
    export_sec.export(name, ExportKind::Func, idx);
    exported_names.insert(name.to_owned());
  }

  if let Some((init_idx, drop_idx)) = global_ref_fns_info {
    if exported_names.insert("__perceus_init_globals".to_owned()) {
      export_sec.export("__perceus_init_globals", ExportKind::Func, init_idx);
    }
    if exported_names.insert("__perceus_drop_globals".to_owned()) {
      export_sec.export("__perceus_drop_globals", ExportKind::Func, drop_idx);
    }
  }

  if options.boundary == crate::WasmBoundary::Component {
    comp_plan.emit_exports(&mut export_sec, &mut exported_names);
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
    if options.boundary != crate::WasmBoundary::Component
      && let TypedExportKind::WasmExport { symbol, .. } = &perceus_fn.export_kind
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
  if import_offset > 0 {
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
  if !options.wasi
    && options.boundary == crate::WasmBoundary::Native
    && let Some((init_idx, _)) = global_ref_fns_info
  {
    module.section(&StartSection { function_index: init_idx });
  }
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
  let code_sec = prune_unreachable_rt_fns(code_sec, import_offset, func_sec.len(), &elem_funcs);
  module.section(&code_sec);
  if !registry.rodata.is_empty() || !codec_plan.number_format_data.is_empty() {
    let mut data_sec = DataSection::new();
    if !codec_plan.number_format_data.is_empty() {
      data_sec.active(
        0,
        &ConstExpr::i32_const(crate::number_format::NUMBER_TABLE_BASE),
        codec_plan.number_format_data.iter().copied(),
      );
    }
    if !registry.rodata.is_empty() {
      data_sec.active(0, &ConstExpr::i32_const(rodata_base), registry.rodata.iter().copied());
    }
    module.section(&data_sec);
  }

  // Emit a complete WebAssembly `name` custom section for every imported, runtime,
  // user, trait-impl, closure, codec, and Component adapter function in strictly
  // ascending function index order (keeping `FN_LIST_BOUNDS_TRAP` named
  // `"&list:nth: index out of bounds"` for trap backtrace compatibility).
  {
    const RT_FN_NAMES: [&str; RUNTIME_FN_COUNT as usize] = [
      "$alloc",
      "$free",
      "$rc_dup",
      "$rc_drop_children",
      "$rc_drop",
      "$rc_drop_reuse",
      "$alloc_reuse",
      "__perceus_live_allocs",
      "__perceus_total_allocs",
      "__perceus_reuse_hits",
      "__perceus_heap_ptr",
      "$str_from_rodata",
      "$str_concat",
      "$str_eq_borrow",
      "$str_char_count",
      "$list_prepare_append",
      "$list_prepare_prepend",
      "$list_remove_at",
      "$str_char_to_byte",
      "$f64_to_str",
      "$pow_f64",
      "$wasi_write_all",
      "$any_eq_borrow",
      "$dispatch_eq_borrow",
      "$dispatch_hash_borrow",
      "$sin_f64",
      "$cos_f64",
      "&list:nth: index out of bounds",
      "$hamt_val_eq",
      "$hamt_val_hash",
      "$hamt_find_entry",
      "$hamt_map_get",
      "$hamt_set_contains",
      "$hamt_put_two",
      "$hamt_put_node",
      "$hamt_map_assoc",
      "$hamt_set_include",
      "$hamt_del_node",
      "$hamt_map_dissoc",
      "$hamt_set_exclude",
      "$hamt_iter_init",
      "$hamt_iter_next",
      "$hamt_collect_entries",
      "$hamt_first_entry",
      "$hamt_set_eq",
      "$hamt_map_eq",
      "$hamt_set_hash",
      "$hamt_map_hash",
    ];
    debug_assert_eq!(RT_FN_NAMES[FN_LIST_BOUNDS_TRAP as usize], "&list:nth: index out of bounds");

    let mut all_fn_names: BTreeMap<u32, String> = BTreeMap::new();
    for (idx, name) in imported_fn_names {
      all_fn_names.insert(idx, name);
    }
    for (slot, &rt_name) in RT_FN_NAMES.iter().enumerate() {
      all_fn_names.insert(import_offset + (slot as u32), rt_name.to_owned());
    }
    for (offset, (ns, def_name, _)) in fn_entries.iter().enumerate() {
      all_fn_names.insert(user_fn_base + (offset as u32), format!("{ns}/{def_name}"));
    }
    for (ns, def_name, _, _, worker_func_idx) in &i64_workers {
      all_fn_names.insert(*worker_func_idx, format!("{ns}/{def_name}$i64"));
    }
    for (offset, impl_entry) in registry.impl_method_fns.iter().enumerate() {
      all_fn_names.insert(impl_fn_base + (offset as u32), impl_entry.owner.clone());
    }
    for (offset, lambda_entry) in registry.lambdas.iter().enumerate() {
      let base_owner = lambda_entry.owner.split("::<lambda_").next().unwrap_or(&lambda_entry.owner);
      all_fn_names.insert(lambda_func_base + (offset as u32), format!("{base_owner}$closure_{offset}"));
    }
    for (offset, wrapper) in registry.global_fn_wrappers.iter().enumerate() {
      all_fn_names.insert(
        wrapper_func_base + (offset as u32),
        format!("{}/{}$fn_wrapper_{offset}", wrapper.target_ns, wrapper.target_def),
      );
    }
    for (offset, tramp) in registry.dyn_trampolines.iter().enumerate() {
      all_fn_names.insert(
        trampoline_func_base + (offset as u32),
        format!("{}::{}$dyn_vtable_{offset}", tramp.trait_key, tramp.method_name),
      );
    }
    if let Some((init_idx, drop_idx)) = global_ref_fns_info {
      all_fn_names.insert(init_idx, "__perceus_init_globals".to_owned());
      all_fn_names.insert(drop_idx, "__perceus_drop_globals".to_owned());
    }
    for (idx, name) in &codec_plan.function_names {
      all_fn_names.insert(*idx, name.clone());
    }
    for (idx, name) in &comp_plan.function_names {
      all_fn_names.insert(*idx, name.clone());
    }
    if let Some((start_func_idx, _, _)) = wasi_start_info {
      all_fn_names.insert(start_func_idx, "_start".to_owned());
    }
    debug_assert_eq!(
      all_fn_names.len() as u32,
      import_offset + func_sec.len(),
      "every emitted WebAssembly function must have an entry in NameSection"
    );

    let mut fn_names = wasm_encoder::NameMap::new();
    for (idx, name) in &all_fn_names {
      fn_names.append(*idx, name);
    }
    let mut names = wasm_encoder::NameSection::new();
    names.functions(&fn_names);
    module.section(&names);
  }

  let bytes = module.finish();

  // Validate emitted WebAssembly bytes so we never return an invalid module.
  wasmparser::Validator::new()
    .validate_all(&bytes)
    .map_err(|err| PerceusCodegenError::new("module", format!("emitted invalid WebAssembly: {err}")))?;

  if options.boundary == crate::WasmBoundary::Component && !options.emit_core {
    return crate::perceus_component::package_perceus_component(bytes, options, &comp_plan);
  }

  Ok(bytes)
}

pub(crate) struct CompileEnv<'a> {
  pub(crate) registry: &'a TypeRegistry,
  pub(crate) user_fns: &'a HashMap<(String, String), UserFnInfo>,
  impl_fns: &'a [UserFnInfo],
  pub(crate) fn_return_safe_int_bounds: &'a HashMap<(String, String), (u128, bool)>,
  packed_bool_plan: &'a collections::list_builder::PackedBoolProgramPlan,
  pub(crate) import_offset: u32,
  pub(crate) wasi: bool,
  pub(crate) boundary: crate::WasmBoundary,
  pub(crate) codecs: &'a crate::perceus_codecs::CodecModulePlan,
  pub(crate) component: &'a crate::perceus_component::ComponentModulePlan,
  io_log_line_idx: Option<u32>,
  pub(crate) init_globals_func_idx: Option<u32>,
}

impl<'a> CompileEnv<'a> {
  fn resolve_impl_target(&self, target: &ImplMethodTarget) -> Option<&'a UserFnInfo> {
    match target {
      ImplMethodTarget::ImplFn(idx) => self.impl_fns.get(*idx),
      ImplMethodTarget::UserFn(ns, def) => self.user_fns.get(&(ns.clone(), def.clone())),
    }
  }
}

#[derive(Clone, Copy)]
pub(super) struct ReuseSlot {
  pub(super) reuse_ptr_local: u32,
  pub(super) src_local: u32,
  pub(super) src_total_bytes: Option<i32>,
  pub(super) src_kind_and_size: Option<i32>,
  pub(super) src_has_heap_children: Option<bool>,
}

pub(crate) type PerceusWasmCtx<'a> = FnCodegen<'a>;

pub(crate) struct FnCodegen<'a> {
  pub(crate) owner: &'a str,
  pub(crate) registry: &'a TypeRegistry,
  user_fns: &'a HashMap<(String, String), UserFnInfo>,
  impl_fns: &'a [UserFnInfo],
  pub(super) fn_return_safe_int_bounds: &'a HashMap<(String, String), (u128, bool)>,
  pub(super) packed_bool_locals: Option<&'a HashSet<PerceusLocal>>,
  pub(crate) import_offset: u32,
  pub(crate) wasi: bool,
  pub(crate) boundary: crate::WasmBoundary,
  pub(crate) codecs: &'a crate::perceus_codecs::CodecModulePlan,
  pub(crate) component: &'a crate::perceus_component::ComponentModulePlan,
  io_log_line_idx: Option<u32>,
  init_globals_func_idx: Option<u32>,
  type_sec: &'a mut TypeSection,
  sig_cache: &'a mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
  param_base: u32,
  wasm_param_count: u32,
  param_count: u32,
  param_types: Vec<ValType>,
  extra_locals: Vec<ValType>,
  local_scopes: HashMap<PerceusLocal, Vec<u32>>,
  local_eff_types: LocalEffTypeMap,
  local_safe_int_bounds: HashMap<PerceusLocal, Vec<Option<(u128, bool)>>>,
  native_local_scopes: HashMap<PerceusLocal, Vec<Option<(u32, NativeNumericKind)>>>,
  recur_native_params: Vec<Option<(u32, NativeNumericKind)>>,
  pub(super) promote_number_lets_to_i64: bool,
  pub(super) let_init_dominating_depth: Option<u32>,
  pub(super) pending_let_map_lookups: Vec<(u32, u32, u32)>,
  pub(super) cached_map_lookups: Vec<(u32, u32, u32)>,
  reuse_slots: HashMap<ReuseToken, ReuseSlot>,
  instrs: Vec<Instruction<'static>>,
  pub(crate) block_depth: u32,
  recur_loop_depth: Option<u32>,
  pub(super) inline_dup_sites: u32,
  pub(super) inline_drop_sites: u32,
}

impl<'a> FnCodegen<'a> {
  pub(crate) fn new(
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
    let mut local_safe_int_bounds: HashMap<PerceusLocal, Vec<Option<(u128, bool)>>> = HashMap::new();
    let mut native_local_scopes: HashMap<PerceusLocal, Vec<Option<(u32, NativeNumericKind)>>> = HashMap::new();
    let mut param_types = Vec::with_capacity(perceus_fn.params.len());
    for (i, param) in perceus_fn.params.iter().enumerate() {
      param_types.push(wasm_val_type(param.ty.as_ref()));
      let key = param.local();
      local_scopes.entry(key.clone()).or_default().push(param_base + (i as u32));
      local_eff_types.entry(key.clone()).or_default().push(param.ty.clone());
      local_safe_int_bounds
        .entry(key.clone())
        .or_default()
        .push(numeric::safe_int_bound_from_type(param.ty.as_ref()));
      native_local_scopes.entry(key).or_default().push(None);
    }
    let param_count = perceus_fn.params.len() as u32;
    let recur_native_params = vec![None; perceus_fn.params.len()];
    Self {
      owner,
      registry: env.registry,
      user_fns: env.user_fns,
      impl_fns: env.impl_fns,
      fn_return_safe_int_bounds: env.fn_return_safe_int_bounds,
      packed_bool_locals: None,
      import_offset: env.import_offset,
      wasi: env.wasi,
      boundary: env.boundary,
      codecs: env.codecs,
      component: env.component,
      io_log_line_idx: env.io_log_line_idx,
      init_globals_func_idx: env.init_globals_func_idx,
      type_sec,
      sig_cache,
      param_base,
      wasm_param_count: param_base + param_count,
      param_count,
      param_types,
      extra_locals: Vec::new(),
      local_scopes,
      local_eff_types,
      local_safe_int_bounds,
      native_local_scopes,
      recur_native_params,
      promote_number_lets_to_i64: false,
      let_init_dominating_depth: None,
      pending_let_map_lookups: Vec::new(),
      cached_map_lookups: Vec::new(),
      reuse_slots: HashMap::new(),
      instrs: Vec::new(),
      block_depth: 0,
      recur_loop_depth: None,
      inline_dup_sites: 0,
      inline_drop_sites: 0,
    }
  }

  pub(crate) fn intern_sig(&mut self, params: Vec<ValType>, results: Vec<ValType>) -> u32 {
    intern_wasm_sig(self.type_sec, self.sig_cache, params, results)
  }

  pub(crate) fn alloc_local(&mut self, ty: ValType) -> u32 {
    let idx = self.wasm_param_count + self.extra_locals.len() as u32;
    self.extra_locals.push(ty);
    idx
  }

  pub(in crate::perceus_codegen) fn bind_local_typed(
    &mut self,
    local: PerceusLocal,
    ty: ValType,
    eff_ty: Arc<CalcitTypeAnnotation>,
  ) -> u32 {
    let idx = self.alloc_local(ty);
    let safe_bound = numeric::safe_int_bound_from_type(eff_ty.as_ref());
    self.local_scopes.entry(local.clone()).or_default().push(idx);
    self.local_eff_types.entry(local.clone()).or_default().push(eff_ty);
    self.local_safe_int_bounds.entry(local.clone()).or_default().push(safe_bound);
    self.native_local_scopes.entry(local).or_default().push(None);
    idx
  }

  fn bind_native_local(&mut self, local: PerceusLocal, kind: NativeNumericKind, eff_ty: Arc<CalcitTypeAnnotation>) -> u32 {
    let idx = self.alloc_local(kind.val_type());
    let safe_bound = numeric::safe_int_bound_from_type(eff_ty.as_ref());
    self.local_scopes.entry(local.clone()).or_default().push(idx);
    self.local_eff_types.entry(local.clone()).or_default().push(eff_ty);
    self.local_safe_int_bounds.entry(local.clone()).or_default().push(safe_bound);
    self.native_local_scopes.entry(local).or_default().push(Some((idx, kind)));
    idx
  }

  pub(in crate::perceus_codegen) fn set_top_local_safe_int_bound(&mut self, local: &PerceusLocal, bound: Option<(u128, bool)>) {
    if let Some(stack) = self.local_safe_int_bounds.get_mut(local)
      && let Some(slot) = stack.last_mut()
      && let Some(b) = bound
    {
      *slot = Some(b);
    }
  }

  pub(in crate::perceus_codegen) fn lookup_local_safe_int_bound(&self, local: &PerceusLocal) -> Option<(u128, bool)> {
    self
      .local_safe_int_bounds
      .get(local)
      .and_then(|stack| stack.last().copied())
      .flatten()
  }

  pub(in crate::perceus_codegen) fn peel_local_wasm_idx(&self, expr: &PerceusExpr) -> Option<(PerceusLocal, u32)> {
    let local = match &expr.kind {
      PerceusExprKind::Local { sym, idx } => PerceusLocal::new(sym.clone(), *idx),
      PerceusExprKind::Dup { local, body, .. } if matches!(&body.kind, PerceusExprKind::Local { sym, idx } if *idx == local.idx && sym == &local.sym) => {
        local.clone()
      }
      _ => return None,
    };
    let wasm_idx = self.lookup_local(&local).ok()?;
    Some((local, wasm_idx))
  }

  pub(in crate::perceus_codegen) fn lookup_cached_map_index(&self, map_wasm_idx: u32, key_wasm_idx: u32) -> Option<u32> {
    self
      .cached_map_lookups
      .iter()
      .rev()
      .find_map(|&(m, k, idx)| (m == map_wasm_idx && k == key_wasm_idx).then_some(idx))
  }

  pub(in crate::perceus_codegen) fn unbind_local(&mut self, local: &PerceusLocal) {
    if let Some(stack) = self.local_scopes.get_mut(local) {
      stack.pop();
    }
    if let Some(stack) = self.local_eff_types.get_mut(local) {
      stack.pop();
    }
    if let Some(stack) = self.local_safe_int_bounds.get_mut(local) {
      stack.pop();
    }
    if let Some(stack) = self.native_local_scopes.get_mut(local) {
      stack.pop();
    }
  }

  pub(in crate::perceus_codegen) fn lookup_local_eff_type(&self, local: &PerceusLocal) -> Option<Arc<CalcitTypeAnnotation>> {
    self.local_eff_types.get(local).and_then(|stack| stack.last().cloned())
  }

  fn lookup_native_local(&self, local: &PerceusLocal) -> Option<(u32, NativeNumericKind)> {
    self
      .native_local_scopes
      .get(local)
      .and_then(|stack| stack.last().copied())
      .flatten()
  }

  fn init_recur_native_params(&mut self, params: &[PerceusParam]) {
    for (i, param) in params.iter().enumerate() {
      let eff = unwrap_schema_alias(param.ty.as_ref()).unwrap_or_else(|| param.ty.clone());
      let Some(kind) = NativeNumericKind::from_type(eff.as_ref()) else {
        continue;
      };
      let native_idx = self.alloc_local(kind.val_type());
      self.emit(Instruction::LocalGet(self.param_base + (i as u32)));
      self.emit_f64_to_native(kind);
      self.emit(Instruction::LocalSet(native_idx));
      self.recur_native_params[i] = Some((native_idx, kind));
      if let Some(stack) = self.native_local_scopes.get_mut(&param.local())
        && let Some(slot) = stack.last_mut()
      {
        *slot = Some((native_idx, kind));
      }
    }
  }

  pub(crate) fn effective_type(&mut self, expr: &PerceusExpr) -> Arc<CalcitTypeAnnotation> {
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

  pub(crate) fn emit(&mut self, instr: Instruction<'static>) {
    let mapped = match instr {
      Instruction::Call(idx) if idx < RUNTIME_FN_COUNT => Instruction::Call(idx + self.import_offset),
      other => other,
    };
    self.instrs.push(mapped);
  }

  pub(crate) fn emit_raw(&mut self, instr: Instruction<'static>) {
    self.instrs.push(instr);
  }

  pub(in crate::perceus_codegen) fn emit_sequence(&mut self, exprs: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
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

  pub(crate) fn resolve_struct_layout(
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

  pub(crate) fn resolve_enum_layout(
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
  fn_key: Option<&(String, String)>,
  perceus_fn: &PerceusFn,
  i64_worker: Option<(u32, &numeric::I64RecursiveWorkerPlan)>,
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let mut cg = FnCodegen::new(owner, perceus_fn, false, env, type_sec, sig_cache);
  if let Some(key) = fn_key {
    cg.packed_bool_locals = env.packed_bool_plan.packed_fn_locals.get(key);
  }
  let has_recur = perceus_fn.body.iter().any(expr_contains_recur);
  if has_recur && let Some(builder_plan) = collections::list_builder::analyze_counted_list_builder(perceus_fn) {
    if fn_key.is_some_and(|k| env.packed_bool_plan.packed_return_fns.contains(k)) {
      cg.emit_packed_bool_builder_fn(perceus_fn, &builder_plan)?;
      return Ok(cg.finish());
    }
    let ret_ty = wasm_val_type(perceus_fn.return_ty.as_ref());
    cg.emit_guarded_counted_list_builder_fn(perceus_fn, &builder_plan, |cg| {
      cg.init_recur_native_params(&perceus_fn.params);
      cg.emit(Instruction::Loop(BlockType::Result(ret_ty)));
      cg.block_depth += 1;
      cg.recur_loop_depth = Some(cg.block_depth);
      cg.emit_sequence(&perceus_fn.body)?;
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      Ok(())
    })?;
    return Ok(cg.finish());
  }
  if has_recur {
    let ret_ty = wasm_val_type(perceus_fn.return_ty.as_ref());
    if let Some(plan) = numeric::analyze_bounded_i64_recur_fn(perceus_fn) {
      let mut i32_tmp: Option<u32> = None;
      let mut fast_i64_locals: Vec<(usize, u32, u128)> = Vec::with_capacity(plan.promoted_params.len());
      for &(k, bound) in &plan.promoted_params {
        fast_i64_locals.push((k, cg.alloc_local(ValType::I64), bound));
      }
      for (pos, &(k, fast_local, bound)) in fast_i64_locals.iter().enumerate() {
        let f64_idx = cg.param_base + (k as u32);
        if bound == u32::MAX as u128 {
          // Bitwise-bounded parameters accept the full `i32::MIN..=u32::MAX` (-2147483648..=4294967295) range.
          cg.emit(Instruction::LocalGet(f64_idx));
          cg.emit(Instruction::I64TruncSatF64S);
          cg.emit(Instruction::LocalTee(fast_local));
          cg.emit(Instruction::F64ConvertI64S);
          cg.emit(Instruction::LocalGet(f64_idx));
          cg.emit(Instruction::F64Eq);

          cg.emit(Instruction::LocalGet(fast_local));
          cg.emit(Instruction::I64Const(2_147_483_648));
          cg.emit(Instruction::I64Add);
          cg.emit(Instruction::I64Const(6_442_450_943));
          cg.emit(Instruction::I64LeU);
          cg.emit(Instruction::I32And);

          cg.emit(Instruction::LocalGet(f64_idx));
          cg.emit(Instruction::I64ReinterpretF64);
          cg.emit(Instruction::I64Const(i64::MIN));
          cg.emit(Instruction::I64Ne);
          cg.emit(Instruction::I32And);
        } else {
          let tmp = *i32_tmp.get_or_insert_with(|| cg.alloc_local(ValType::I32));
          cg.emit(Instruction::LocalGet(f64_idx));
          cg.emit(Instruction::I32TruncSatF64S);
          cg.emit(Instruction::LocalTee(tmp));
          cg.emit(Instruction::I64ExtendI32S);
          cg.emit(Instruction::LocalSet(fast_local));

          cg.emit(Instruction::LocalGet(tmp));
          cg.emit(Instruction::F64ConvertI32S);
          cg.emit(Instruction::LocalGet(f64_idx));
          cg.emit(Instruction::F64Eq);

          cg.emit(Instruction::LocalGet(tmp));
          cg.emit(Instruction::I32Const(33_554_431));
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::I32Const(67_108_862));
          cg.emit(Instruction::I32LeU);
          cg.emit(Instruction::I32And);

          cg.emit(Instruction::LocalGet(f64_idx));
          cg.emit(Instruction::I64ReinterpretF64);
          cg.emit(Instruction::I64Const(i64::MIN));
          cg.emit(Instruction::I64Ne);
          cg.emit(Instruction::I32And);
        }

        if pos > 0 {
          cg.emit(Instruction::I32And);
        }
      }
      for &(param_idx, is_inc, limit) in &plan.entry_order_checks {
        let fast_p = fast_i64_locals
          .iter()
          .find_map(|&(k, local, _)| (k == param_idx).then_some(local))
          .expect("entry_order_checks param must be promoted");
        cg.emit(Instruction::LocalGet(fast_p));
        match limit {
          numeric::EqualityGuardLimit::Param(limit_idx) => {
            let fast_limit = fast_i64_locals
              .iter()
              .find_map(|&(k, local, _)| (k == limit_idx).then_some(local))
              .expect("entry_order_checks limit param must be promoted");
            cg.emit(Instruction::LocalGet(fast_limit));
          }
          numeric::EqualityGuardLimit::Const(c) => {
            cg.emit(Instruction::I64Const(c));
          }
        }
        cg.emit(if is_inc { Instruction::I64LeS } else { Instruction::I64GeS });
        cg.emit(Instruction::I32And);
      }

      cg.emit(Instruction::If(BlockType::Result(ret_ty)));
      cg.block_depth += 1;
      {
        cg.init_recur_native_params(&perceus_fn.params);
        cg.promote_number_lets_to_i64 = true;
        for &(k, fast_local, bound) in &fast_i64_locals {
          let p_local = perceus_fn.params[k].local();
          cg.recur_native_params[k] = Some((fast_local, NativeNumericKind::I64S));
          if let Some(stack) = cg.native_local_scopes.get_mut(&p_local)
            && let Some(slot) = stack.last_mut()
          {
            *slot = Some((fast_local, NativeNumericKind::I64S));
          }
          if let Some(stack) = cg.local_safe_int_bounds.get_mut(&p_local)
            && let Some(slot) = stack.last_mut()
          {
            *slot = Some((bound, true));
          }
        }
        cg.emit(Instruction::Loop(BlockType::Result(ret_ty)));
        cg.block_depth += 1;
        cg.recur_loop_depth = Some(cg.block_depth);
        cg.emit_sequence(&perceus_fn.body)?;
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.promote_number_lets_to_i64 = false;
        cg.recur_native_params.fill(None);
        for param in &perceus_fn.params {
          let p_local = param.local();
          if let Some(stack) = cg.native_local_scopes.get_mut(&p_local)
            && let Some(slot) = stack.last_mut()
          {
            *slot = None;
          }
          if let Some(stack) = cg.local_safe_int_bounds.get_mut(&p_local)
            && let Some(slot) = stack.last_mut()
          {
            *slot = numeric::safe_int_bound_from_type(param.ty.as_ref());
          }
        }
      }
      cg.emit(Instruction::Else);
      {
        cg.init_recur_native_params(&perceus_fn.params);
        cg.emit(Instruction::Loop(BlockType::Result(ret_ty)));
        cg.block_depth += 1;
        cg.recur_loop_depth = Some(cg.block_depth);
        cg.emit_sequence(&perceus_fn.body)?;
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    } else {
      cg.init_recur_native_params(&perceus_fn.params);
      cg.emit(Instruction::Loop(BlockType::Result(ret_ty)));
      cg.block_depth += 1;
      cg.recur_loop_depth = Some(cg.block_depth);
      cg.emit_sequence(&perceus_fn.body)?;
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
  } else if let Some((worker_idx, plan)) = i64_worker {
    let ret_ty = wasm_val_type(perceus_fn.return_ty.as_ref());
    let mut fast_i64_locals = Vec::with_capacity(plan.param_ranges.len());
    for (pos, &(min_v, max_v)) in plan.param_ranges.iter().enumerate() {
      let f64_idx = cg.param_base + (pos as u32);
      let fast_local = cg.alloc_local(ValType::I64);
      fast_i64_locals.push(fast_local);
      // Exact integer check: `f64.convert_i64_s(i64.trunc_sat_f64_s(x)) == x`
      cg.emit(Instruction::LocalGet(f64_idx));
      cg.emit(Instruction::I64TruncSatF64S);
      cg.emit(Instruction::LocalTee(fast_local));
      cg.emit(Instruction::F64ConvertI64S);
      cg.emit(Instruction::LocalGet(f64_idx));
      cg.emit(Instruction::F64Eq);

      // Inclusive range check: `(x_i64 - min_v) <=u (max_v - min_v)`
      let span = (i128::from(max_v) - i128::from(min_v)) as u64;
      cg.emit(Instruction::LocalGet(fast_local));
      if min_v != 0 {
        cg.emit(Instruction::I64Const(min_v));
        cg.emit(Instruction::I64Sub);
      }
      cg.emit(Instruction::I64Const(span as i64));
      cg.emit(Instruction::I64LeU);
      cg.emit(Instruction::I32And);

      // Reject `-0.0` (`0x8000_0000_0000_0000 == i64::MIN`)
      cg.emit(Instruction::LocalGet(f64_idx));
      cg.emit(Instruction::I64ReinterpretF64);
      cg.emit(Instruction::I64Const(i64::MIN));
      cg.emit(Instruction::I64Ne);
      cg.emit(Instruction::I32And);

      if pos > 0 {
        cg.emit(Instruction::I32And);
      }
    }
    cg.emit(Instruction::If(BlockType::Result(ret_ty)));
    cg.block_depth += 1;
    for &fast_local in &fast_i64_locals {
      cg.emit(Instruction::LocalGet(fast_local));
    }
    cg.emit_raw(Instruction::Call(worker_idx));
    cg.emit(Instruction::F64ConvertI64S);
    cg.emit(Instruction::Else);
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
    cg.init_recur_native_params(&entry.func.params);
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

pub(in crate::perceus_codegen) fn expr_contains_recur(expr: &PerceusExpr) -> bool {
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
    PerceusExprKind::ResetRef { target, value } => expr_contains_recur(target) || expr_contains_recur(value),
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
