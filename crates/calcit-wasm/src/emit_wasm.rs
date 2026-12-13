//! Minimal WASM codegen for Calcit — generates binary `.wasm` via `wasm-encoder`.
//!
//! Supports a small subset of Calcit for demonstration purposes:
//! - `defn` with fixed-arity arguments (all f64)
//! - `let` bindings
//! - `if` conditionals
//! - Arithmetic: `&+`, `&-`, `&*`, `&/`, `&number:rem`
//! - Comparisons: `&<`, `&>`, `&=`
//! - `recur` (tail recursion via WASM loop)
//! - Number literals, Bool literals, Nil/Unit (→ 0.0)
//! - Tag values (compiled to f64 integer constants)
//! - Struct creation (`&%{}`) and field access (`&struct:nth`, `&struct:get`)
//! - Tuple creation (`::`) and field access (`&enum:nth`)
//!
//! All values are represented as f64 (matching Calcit's single numeric type).
//! Booleans: true → 1.0, false/nil → 0.0.
//! Tags: mapped to positive f64 integers at compile time.
//! Struct/Enum pointers: i32 offsets into linear memory, converted to/from f64.
//! Output is a `.wasm` binary that can be loaded by Node.js, Deno, or any WASM runtime.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;

use wasm_encoder::{
  CodeSection, ConstExpr, ExportKind, ExportSection, Function, FunctionSection, GlobalSection, GlobalType, Ieee64, Instruction,
  MemorySection, MemoryType, Module, TypeSection, ValType,
};

use calcit_core::builtins::syntax::get_raw_args_fn;
use calcit_core::calcit::data_shape::{DataShapeGraph, DataShapeNode};
use calcit_core::calcit::type_annotation::TypeBindings;
use calcit_core::calcit::{
  Calcit, CalcitArgLabel, CalcitEnumDef, CalcitFnArgs, CalcitFnTypeAnnotation, CalcitImport, CalcitLocal, CalcitNumericRefinement,
  CalcitProc, CalcitStructDef, CalcitSyntax, CalcitTypeAnnotation, DYNAMIC_TYPE, ImportInfo, MethodKind, NullableOrigin,
};
use calcit_core::program;
use calcit_core::runner::preprocess::{
  expression_definitely_diverges, infer_static_type_from_expr, resolve_runtime_method_callable, resolve_static_trait_callable,
  type_statically_implements_trait,
};

mod any_box;
mod closure;
mod component;
mod component_abi;
mod control_flow;
mod dyn_trait;
mod edn_parse;
mod equality;
pub(crate) mod http_outgoing;
mod http_proxy;
mod link;
mod math_ops;
mod memory;
mod methods;
pub(crate) mod number_format;
pub(crate) mod realtime_server;
mod runtime;
mod specialization;
mod static_data;
mod structs;
mod type_evidence;
mod validation;
mod wasi_io;

use static_data::*;

use component::{
  ComponentListCodec, ComponentStructCodec, ComponentTupleCodec, ComponentValueCodecs, ComponentVariantCodec, build_component_drop_fn,
  build_component_enum_lift_fn, build_component_enum_lower_fn, build_component_list_lift_fn, build_component_list_lower_fn,
  build_component_post_return_fn, build_component_struct_lift_fn, build_component_struct_lower_fn, build_component_tuple_lift_fn,
  build_component_tuple_lower_fn, build_component_variant_lift_fn, build_component_variant_lower_fn, collect_component_compound_types,
  collect_component_owned_types, component_fields_layout, component_memory_layout, push_component_result_reclaim, push_load_value_flat,
  push_store_value_flat,
};
use memory::{
  ComponentMemoryGlobals, INITIAL_PERSISTENT_COMPACT_THRESHOLD, INITIAL_PERSISTENT_SEMI_SPACE_BYTES, PersistentPromoteFns,
  PromoteTypeTags, RelocateScratchFns, WasiHttpStreamGlobals, WasmGlobalLayout, WasmMemoryLayout, build_arena_reset_fn,
  build_rt_arena_alloc_fn, build_rt_cheney_scan_fn, build_rt_commit_defref_fn, build_rt_compact_persistent_fn,
  build_rt_component_rewind_to_mark_fn, build_rt_component_turn_enter_fn, build_rt_component_turn_exit_fn,
  build_rt_copy_shallow_map_node_fn, build_rt_copy_shallow_value_fn, build_rt_fwd_get_fn, build_rt_fwd_grow_fn,
  build_rt_fwd_mark_flag_fn, build_rt_fwd_put_fn, build_rt_is_heap_ptr_fn, build_rt_persistent_alloc_fn, build_rt_promote_map_node_fn,
  build_rt_promote_value_fn, build_rt_relocate_scratch_refs_fn, build_rt_turn_end_fn, build_rt_turn_enter_fn, build_rt_work_grow_fn,
  build_rt_work_push_fn,
};
use methods::{emit_call_args, emit_method_invoke, emit_type_of_local};
use runtime::{
  HostImport, ModuleFunctionLayout, RuntimeFns, WasiComponentReadDirImports, WasiComponentReadImports, WasiComponentWriteImports,
  build_runtime_fns, build_utf8_valid_fn, build_wasi_component_get_env_fn, build_wasi_component_open_at_fn,
  build_wasi_component_random_get_fn, build_wasi_component_read_bytes_fn, build_wasi_component_read_dir_fn,
  build_wasi_component_route_path_fn, build_wasi_component_select_preopen_fn, build_wasi_component_wait_fn,
  build_wasi_component_write_bytes_fn, build_wasi_get_args_fn, build_wasi_get_env_fn, build_wasi_open_path_fn, build_wasi_read_dir_fn,
  build_wasi_read_text_fn, build_wasi_wait_fn, build_wasi_write_all_fn, build_wasi_write_text_fn, build_wasm_module, core_host_import,
  host_imports_for_target,
};
#[allow(unused_imports)]
use structs::{
  EnumLayouts, StructFieldKind, StructFieldLayout, StructLayout, StructLayouts, collect_enum_layouts, collect_struct_layouts,
  component_struct_identity, emit_alloc_legacy_enum_from_f64_locals, emit_alloc_nominal_enum_from_f64_locals, emit_enum_assoc,
  emit_enum_count, emit_enum_definition, emit_enum_new, emit_enum_new_raw_i32, emit_enum_nth, emit_enum_nth_as_repr,
  emit_load_enum_payload_as_f64, emit_load_struct_field_as_repr, emit_named_enum_new, emit_named_enum_new_raw_i32,
  emit_store_compact_header, emit_store_enum_header, emit_store_struct_field_expr, emit_store_struct_field_from_f64_local,
  emit_struct_assoc_at, emit_struct_contains, emit_struct_count, emit_struct_def, emit_struct_field_tag, emit_struct_get,
  emit_struct_get_name, emit_struct_matches, emit_struct_new, emit_struct_new_raw_i32, emit_struct_nth, emit_struct_nth_as_repr,
  emit_struct_to_map, emit_struct_with_at, enum_identity_tag, option_niche_inner, qualify_for_definition_ref, resolve_enum_ref,
  resolve_struct_ref, try_parse_defrecord_form,
};

/// Low memory holds WASI scratch, the private Number formatter stack, and its
/// read-only decimal table. String literals begin after this reserved region.
const HEAP_BASE: i32 = 16 * 1024;
/// Global index for the heap pointer (bump allocator).
const HEAP_PTR_GLOBAL: u32 = 0;
/// Magic marker written at `raw_base` of every heap allocation. Used by
/// `type-of` to distinguish real pointers from raw f64 numbers that happen to
/// fall inside the heap address range. Value chosen to be unlikely to appear
/// as the low 32 bits of a typical integer f64 value.
const HEAP_MAGIC: i32 = 0xCA1C_17A9u32 as i32;

/// Convert f64 to wasm-encoder's Ieee64 representation.
fn f64_const(v: f64) -> Instruction<'static> {
  Instruction::F64Const(Ieee64::from(v))
}

/// MemArg for f64 load/store (8-byte aligned, memory 0).
fn mem_arg_f64(offset: u64) -> wasm_encoder::MemArg {
  wasm_encoder::MemArg {
    offset,
    align: 3, // log2(8) = 3
    memory_index: 0,
  }
}

/// MemArg for i64 load/store (8-byte aligned, memory 0).
fn mem_arg_i64(offset: u64) -> wasm_encoder::MemArg {
  wasm_encoder::MemArg {
    offset,
    align: 3,
    memory_index: 0,
  }
}

fn mem_arg_f32(offset: u64) -> wasm_encoder::MemArg {
  wasm_encoder::MemArg {
    offset,
    align: 2,
    memory_index: 0,
  }
}

fn mem_arg_i16(offset: u64) -> wasm_encoder::MemArg {
  wasm_encoder::MemArg {
    offset,
    align: 1,
    memory_index: 0,
  }
}

/// MemArg for i32 load/store (4-byte aligned, memory 0).
fn mem_arg_i32(offset: u64) -> wasm_encoder::MemArg {
  wasm_encoder::MemArg {
    offset,
    align: 2, // log2(4) = 2
    memory_index: 0,
  }
}

/// MemArg for single-byte load/store (1-byte aligned, memory 0).
fn mem_arg_byte(offset: u64) -> wasm_encoder::MemArg {
  wasm_encoder::MemArg {
    offset,
    align: 0, // 2^0 = 1 byte
    memory_index: 0,
  }
}

mod edn;
/// Emit a WASM binary module from the compiled program.
/// Processes functions from all namespaces in the program.
mod heap;
mod hof;
mod lists;
mod maps;
mod sets;
mod strings;
use self::component_abi::*;
use self::control_flow::*;
use self::equality::*;
use self::specialization::*;
use self::type_evidence::*;
use self::validation::*;
pub use self::validation::{
  validate_perceus_target_in_program, validate_wasm_boundary, validate_wasm_boundary_with_options, validate_wasm_boundary_with_world,
  validate_wasm_target, validate_wasm_target_with_options, validate_wasm_target_with_world,
};
use self::wasi_io::*;

use edn::*;
#[allow(unused_imports)]
pub(super) use heap::*; // makes heap fns available to sibling submodules via `use super::*`
use hof::*;
use lists::*;
use maps::*;
use sets::*;
use strings::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WasmTarget {
  #[default]
  Core,
  Wasi,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WasmBoundary {
  #[default]
  Native,
  Component,
}

impl FromStr for WasmBoundary {
  type Err = String;

  fn from_str(value: &str) -> Result<Self, Self::Err> {
    match value {
      "native" => Ok(Self::Native),
      "component" => Ok(Self::Component),
      _ => Err(format!(
        "E_WASM_BOUNDARY: unknown WASM boundary `{value}`; expected `native` or `component`"
      )),
    }
  }
}

impl FromStr for WasmTarget {
  type Err = String;

  fn from_str(value: &str) -> Result<Self, Self::Err> {
    match value {
      "core" => Ok(Self::Core),
      "wasi" => Ok(Self::Wasi),
      _ => Err(format!("E_WASM_TARGET: unknown WASM target `{value}`; expected `core` or `wasi`")),
    }
  }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WasiWorld {
  #[default]
  Command,
  Http,
  Realtime,
}

impl FromStr for WasiWorld {
  type Err = String;

  fn from_str(value: &str) -> Result<Self, Self::Err> {
    match value {
      "command" => Ok(Self::Command),
      "http" => Ok(Self::Http),
      "realtime" => Ok(Self::Realtime),
      _ => Err(format!(
        "E_WASI_WORLD: unknown WASI world `{value}`; expected `command`, `http`, or `realtime`"
      )),
    }
  }
}

fn deterministic_namespace_order(program_data: &program::CompiledProgram, first: Option<&str>) -> Vec<String> {
  let mut namespaces = program_data.keys().map(|namespace| namespace.to_string()).collect::<Vec<_>>();
  namespaces.sort_unstable();
  if let Some(first) = first
    && let Ok(index) = namespaces.binary_search_by(|namespace| namespace.as_str().cmp(first))
  {
    let first = namespaces.remove(index);
    namespaces.insert(0, first);
  }
  namespaces
}

fn deterministic_definition_order(file: &program::CompiledFileData) -> Vec<(&Arc<str>, &program::CompiledDef)> {
  let mut definitions = file.defs.iter().collect::<Vec<_>>();
  definitions.sort_unstable_by_key(|(name, _)| *name);
  definitions
}

pub fn emit_wasm(init_ns: &str, init_def: &str, emit_path: &str, target: WasmTarget, boundary: WasmBoundary) -> Result<(), String> {
  emit_wasm_with_world(init_ns, init_def, emit_path, target, boundary, WasiWorld::Command)
}

pub fn emit_wasm_with_world(
  init_ns: &str,
  init_def: &str,
  emit_path: &str,
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
) -> Result<(), String> {
  emit_wasm_with_options(init_ns, init_def, emit_path, target, boundary, world, false)
}

pub fn emit_wasm_with_options(
  init_ns: &str,
  init_def: &str,
  emit_path: &str,
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
  emit_core: bool,
) -> Result<(), String> {
  emit_wasm_with_output(init_ns, init_def, emit_path, None, target, boundary, world, emit_core)
}

#[allow(clippy::too_many_arguments)]
pub fn emit_wasm_with_output(
  init_ns: &str,
  init_def: &str,
  emit_path: &str,
  output_file: Option<&str>,
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
  emit_core: bool,
) -> Result<(), String> {
  emit_wasm_impl(
    init_ns,
    init_def,
    emit_path,
    WasiEmitConfig {
      target,
      boundary,
      world,
      emit_core,
      write_output: true,
      output_file: output_file.map(std::path::PathBuf::from),
      verbose: calcit_core::runner::preprocess::verbose_preprocess(),
    },
  )
}

pub fn check_wasm_command_component(init_ns: &str, init_def: &str) -> Result<(), String> {
  check_wasi_component(init_ns, init_def, WasiWorld::Command)
}

pub fn check_wasi_component(init_ns: &str, init_def: &str, world: WasiWorld) -> Result<(), String> {
  check_wasm_codegen(init_ns, init_def, WasmTarget::Wasi, WasmBoundary::Component, world)
}

/// Validate target capabilities and run dry-run WASM codegen without writing `program.wasm`.
pub fn check_wasm_codegen(
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
) -> Result<(), String> {
  check_wasm_codegen_with_options(init_ns, init_def, target, boundary, world, false)
}

/// Validate target capabilities and run dry-run WASM codegen with explicit `--emit-core` mode.
pub fn check_wasm_codegen_with_options(
  init_ns: &str,
  init_def: &str,
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
  emit_core: bool,
) -> Result<(), String> {
  emit_wasm_impl(
    init_ns,
    init_def,
    "",
    WasiEmitConfig {
      target,
      boundary,
      world,
      emit_core,
      write_output: false,
      output_file: None,
      verbose: calcit_core::runner::preprocess::verbose_preprocess(),
    },
  )
}

struct WasiEmitConfig {
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
  emit_core: bool,
  write_output: bool,
  output_file: Option<std::path::PathBuf>,
  verbose: bool,
}

fn emit_wasm_impl(init_ns: &str, init_def: &str, emit_path: &str, config: WasiEmitConfig) -> Result<(), String> {
  let WasiEmitConfig {
    target,
    boundary,
    world,
    emit_core,
    write_output,
    output_file,
    verbose,
  } = config;
  let program_data = program::clone_compiled_program_snapshot()?;
  if emit_core && target != WasmTarget::Wasi {
    return Err("E_WASI_EMIT_CORE: `--emit-core` is only supported for `calcit wasi`".into());
  }
  if emit_core && boundary != WasmBoundary::Component {
    return Err("E_WASI_EMIT_CORE: `--emit-core` requires `--boundary component`".into());
  }
  if target == WasmTarget::Wasi && world == WasiWorld::Http && boundary != WasmBoundary::Component {
    return Err("E_WASI_WORLD: `--world http` requires `--boundary component`; WASI Preview 1 has no HTTP proxy world".into());
  }
  if target == WasmTarget::Wasi && world == WasiWorld::Realtime && boundary != WasmBoundary::Component {
    return Err(
      "E_WASI_WORLD: `--world realtime` requires `--boundary component`; WASI Preview 1 has no realtime component world".into(),
    );
  }
  validate_wasm_target_in_program_with_emit_core(&program_data, init_ns, init_def, target, world, emit_core)?;
  validate_stdin_boundary(&program_data, init_ns, init_def, target, boundary, world)?;
  let mut wasi_http_handler_mode = http_proxy::WasiHttpHandlerMode::Buffered;
  let mut world_import_adapters = if target == WasmTarget::Wasi && boundary == WasmBoundary::Component {
    match world {
      WasiWorld::Command => validate_wasm_command_component_in_program(&program_data, init_ns, init_def, emit_core)?,
      WasiWorld::Http => {
        let (adapters, mode) = http_proxy::validate_wasi_http_component_in_program(&program_data, init_ns, init_def, emit_core)?;
        wasi_http_handler_mode = mode;
        adapters
      }
      WasiWorld::Realtime => Vec::new(),
    }
  } else {
    Vec::new()
  };

  let wasi_command_component = target == WasmTarget::Wasi && boundary == WasmBoundary::Component && world == WasiWorld::Command;
  let wasi_http_proxy = target == WasmTarget::Wasi && boundary == WasmBoundary::Component && world == WasiWorld::Http;
  let wasi_http_streaming = wasi_http_proxy && wasi_http_handler_mode == http_proxy::WasiHttpHandlerMode::Streaming;
  let wasi_realtime = target == WasmTarget::Wasi && boundary == WasmBoundary::Component && world == WasiWorld::Realtime;
  let trap_diagnostics =
    (wasi_command_component || wasi_http_proxy) && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_trap);
  let wasi_http_stdio =
    wasi_http_proxy && (trap_diagnostics || reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_stdio));
  let wasi_http_clocks = wasi_http_proxy && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_clocks);
  let wasi_http_random = wasi_http_proxy && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_random);
  let wasi_http_env = wasi_http_proxy && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_env);
  let wasi_command_file = wasi_command_component && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_file);
  let wasi_command_read_dir =
    wasi_command_component && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_read_dir);
  let wasi_command_fs_common = wasi_command_file || wasi_command_read_dir;
  let wasi_command_stdin = wasi_command_component && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_stdin);
  let wasi_command_clocks = wasi_command_component && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_clocks);
  let wasi_command_wait = wasi_command_component && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_wait);
  let wasi_command_random = wasi_command_component && reachable_wasi_effect(&program_data, init_ns, init_def, expr_uses_wasi_random);

  let mut component_import_adapters =
    if boundary == WasmBoundary::Component && (target == WasmTarget::Core || (wasi_realtime && emit_core)) {
      collect_component_import_adapters(&program_data)?
    } else if wasi_command_component || wasi_http_proxy {
      std::mem::take(&mut world_import_adapters)
    } else {
      Vec::new()
    };
  if wasi_command_component {
    component_import_adapters.push(ComponentImportAdapter {
      definition: "calcit.core/get-args".into(),
      module: "wasi:cli/environment@0.3.1".into(),
      symbol: "get-arguments".into(),
      raw_index: 0,
      source_arity: 0,
      invocation: ComponentAbiInvocation::Sync,
      parameters: vec![],
      result: ComponentAbiType::List(Box::new(ComponentAbiType::String)),
    });
  }

  let ReachableProgram {
    defs: reachable_defs,
    extra_exprs: reachable_extra_exprs,
    reflects_enum_definitions,
  } = collect_reachable_program_defs(
    &program_data,
    ReachabilityConfig {
      init_ns,
      init_def,
      target,
      extra_imports: &component_import_adapters,
      wasi_command_component,
      wasi_http_proxy,
      wasi_realtime,
      wasi_command_read_dir,
    },
  );

  // First pass: extract reachable function signatures from all namespaces,
  // while counting pre-pruning fn_defs per bare name so Native export names
  // stay qualified if an uncalled same-named dependency exists.
  let mut fn_defs: Vec<(String, String, CalcitFnArgs, Vec<Calcit>)> = Vec::new(); // (ns, def_name, args, body)
  let mut native_export_name_counts: HashMap<String, usize> = HashMap::new();

  // Collect init_ns first, then other namespaces (ordering for export clarity)
  let ns_order = deterministic_namespace_order(&program_data, Some(init_ns));

  for ns in &ns_order {
    let Some(file_info) = program_data.get(ns.as_str()) else {
      continue;
    };
    for (def_name, compiled) in deterministic_definition_order(file_info) {
      if compiled.kind != program::CompiledDefKind::Fn {
        continue;
      }
      if is_wasm_import_def(&compiled.preprocessed_code) {
        if reachable_defs.contains(&(ns.to_string(), def_name.to_string())) {
          parse_wasm_import_def(&compiled.preprocessed_code).ok_or_else(|| {
            format!("[wasm] invalid import declaration {ns}/{def_name}: expected `defwasm-import name (args) |module |field`")
          })?;
        }
        continue;
      }
      if !reachable_defs.contains(&(ns.to_string(), def_name.to_string())) {
        if extract_fn_parts(&compiled.preprocessed_code).is_ok() {
          *native_export_name_counts.entry(def_name.to_string()).or_insert(0) += 1;
        }
        continue;
      }
      match extract_fn_parts(&compiled.preprocessed_code) {
        Ok((args, body)) => {
          *native_export_name_counts.entry(def_name.to_string()).or_insert(0) += 1;
          fn_defs.push((ns.to_string(), def_name.to_string(), args, body));
        }
        Err(e) => {
          if must_reject_extraction_failure(init_ns, ns, &compiled.preprocessed_code) {
            return Err(format!("[wasm] target function {ns}/{def_name} is not compilable: {e}"));
          }
          if write_output && verbose {
            eprintln!("[wasm] omitting unsupported dependency {ns}/{def_name}: {e}");
          }
        }
      }
    }
  }

  if fn_defs.is_empty() {
    return Err(format!("namespace not found or no functions: {init_ns}"));
  }
  let wasi_command_stdio = wasi_command_component
    && (trap_diagnostics
      || fn_defs.iter().any(|(namespace, name, _, body)| {
        (namespace != "calcit.core" || name.starts_with("&calcit:test:")) && body.iter().any(expr_uses_wasi_stdio)
      }));
  let wasi_command_stackful = wasi_command_stdio
    || wasi_command_fs_common
    || wasi_command_stdin
    || wasi_command_wait
    || (wasi_command_component
      && component_import_adapters
        .iter()
        .any(|adapter| adapter.invocation == ComponentAbiInvocation::Async));
  // Build the import table before assigning user function indices. Built-in imports
  // stay first so internal lowering keeps its stable indices; user declarations
  // append after them.
  // A Component contract must account for every host dependency. The legacy
  // core target keeps its broad host table, while the Component boundary only
  // imports explicitly declared functions through typed Canonical ABI shapes.
  let mut host_imports = if boundary == WasmBoundary::Component {
    Vec::new()
  } else {
    host_imports_for_target(target)
  };
  let mut component_adapters = if boundary == WasmBoundary::Component && (target == WasmTarget::Core || wasi_realtime) {
    let provisional_fn_index = fn_defs
      .iter()
      .map(|(namespace, name, _, _)| (format!("{namespace}/{name}"), 0))
      .collect::<HashMap<_, _>>();
    let adapters = collect_component_export_adapters(&program_data, &fn_defs, &provisional_fn_index)?;
    if wasi_realtime {
      realtime_server::validate_wasi_realtime_component_in_program(&program_data, init_ns, emit_core, &adapters)?;
    }
    adapters
  } else {
    Vec::new()
  };
  let mut wasm_import_names: HashMap<String, u32> = HashMap::new();
  let mut wasm_import_arities: HashMap<String, u32> = HashMap::new();
  let mut component_async_canonical_imports = None;
  let mut component_stackless_canonical_imports = None;
  if boundary == WasmBoundary::Component {
    if wasi_command_component {
      host_imports.push(HostImport {
        module: "wasi:cli/exit@0.3.1".into(),
        name: "exit-with-code".into(),
        params: vec![ValType::I32],
        results: vec![],
      });
    } else if wasi_http_proxy {
      host_imports.extend(http_proxy::wasi_http_proxy_imports(
        wasi_http_stdio,
        wasi_http_clocks,
        wasi_http_random,
        wasi_http_env,
      ));
    }
    for adapter in &mut component_import_adapters {
      let index = host_imports.len() as u32;
      adapter.raw_index = index;
      let (params, results) = component_import_signature(adapter);
      host_imports.push(HostImport {
        module: adapter.module.clone(),
        name: component_import_emitted_symbol(adapter),
        params,
        results,
      });
    }
    if wasi_command_component {
      host_imports.push(HostImport {
        module: "wasi:cli/environment@0.3.1".into(),
        name: "get-environment".into(),
        params: vec![ValType::I32],
        results: vec![],
      });
      if wasi_command_file {
        host_imports.extend(wasi_component_file_imports());
      } else if wasi_command_read_dir {
        host_imports.extend(wasi_component_fs_common_imports());
      }
      if wasi_command_read_dir {
        host_imports.extend(wasi_component_read_dir_imports());
      }
      if wasi_command_stdin {
        host_imports.extend(wasi_component_stdin_imports());
      }
      if wasi_command_clocks {
        host_imports.push(HostImport {
          module: "wasi:clocks/monotonic-clock@0.3.1".into(),
          name: "now".into(),
          params: vec![],
          results: vec![ValType::I64],
        });
        host_imports.push(HostImport {
          module: "wasi:clocks/system-clock@0.3.1".into(),
          name: "now".into(),
          params: vec![ValType::I32],
          results: vec![],
        });
      }
      if wasi_command_wait {
        host_imports.push(HostImport {
          module: "wasi:clocks/monotonic-clock@0.3.1".into(),
          name: "[async-lower]wait-for".into(),
          params: vec![ValType::I64],
          results: vec![ValType::I32],
        });
      }
      if wasi_command_random {
        host_imports.push(HostImport {
          module: "wasi:random/random@0.3.1".into(),
          name: "get-random-bytes".into(),
          params: vec![ValType::I64, ValType::I32],
          results: vec![],
        });
      }
      if wasi_command_stdio {
        for interface in ["stdout", "stderr"] {
          let module = format!("wasi:cli/{interface}@0.3.1");
          for (name, params, results) in [
            ("[stream-new-0]write-via-stream", vec![], vec![ValType::I64]),
            ("[stream-write-0]write-via-stream", vec![ValType::I32; 3], vec![ValType::I32]),
            ("[stream-drop-writable-0]write-via-stream", vec![ValType::I32], vec![]),
            ("[future-read-1]write-via-stream", vec![ValType::I32; 2], vec![ValType::I32]),
            ("[future-drop-readable-1]write-via-stream", vec![ValType::I32], vec![]),
            ("write-via-stream", vec![ValType::I32], vec![ValType::I32]),
          ] {
            host_imports.push(HostImport {
              module: module.clone(),
              name: name.into(),
              params,
              results,
            });
          }
        }
      }
      if wasi_command_stackful {
        host_imports.push(HostImport {
          module: "[export]wasi:cli/run@0.3.1".into(),
          name: "[task-return]run".into(),
          params: vec![ValType::I32],
          results: vec![],
        });
      }
    }
    if wasi_command_fs_common
      || wasi_command_stdin
      || wasi_command_wait
      || component_import_adapters
        .iter()
        .any(|adapter| adapter.invocation == ComponentAbiInvocation::Async)
      || component_adapters.iter().any(|adapter| adapter.stream_consumer.is_some())
    {
      component_async_canonical_imports = Some(register_component_async_canonical_imports(&mut host_imports));
    }
    if component_adapters
      .iter()
      .any(|adapter| adapter.stackless_tail_import.is_some() || adapter.stream_consumer.is_some())
    {
      component_stackless_canonical_imports = Some(register_component_stackless_canonical_imports(&mut host_imports));
    }
    for adapter in &mut component_adapters {
      let module = component_export_task_return_module(adapter);
      if let Some(consumer) = &mut adapter.stream_consumer {
        register_component_stream_canonical_imports(&mut host_imports, &module, &adapter.symbol, consumer);
      }
    }
    for adapter in &mut component_adapters {
      if adapter.invocation != ComponentAbiInvocation::Async {
        continue;
      }
      let index = host_imports.len() as u32;
      adapter.task_return_index = Some(index);
      host_imports.push(HostImport {
        module: component_export_task_return_module(adapter),
        name: component_task_return_symbol(&adapter.symbol),
        params: component_task_return_signature(&adapter.result),
        results: vec![],
      });
    }
  } else {
    for ns in &ns_order {
      let Some(file_info) = program_data.get(ns.as_str()) else {
        continue;
      };
      for (def_name, compiled) in deterministic_definition_order(file_info) {
        if !is_wasm_import_def(&compiled.preprocessed_code) {
          continue;
        }
        let (module, name, args) = parse_wasm_import_def(&compiled.preprocessed_code).ok_or_else(|| {
          format!("[wasm] invalid import declaration {ns}/{def_name}: expected `defwasm-import name (args) |module |field`")
        })?;
        let arity =
          wasm_import_arity(&args).map_err(|reason| format!("[wasm] invalid import declaration {ns}/{def_name}: {reason}"))?;
        let index = host_imports.len() as u32;
        host_imports.push(HostImport {
          module,
          name,
          params: vec![ValType::F64; arity as usize],
          results: vec![ValType::F64],
        });
        let qualified = format!("{ns}/{def_name}");
        wasm_import_names.insert(qualified.clone(), index);
        wasm_import_names.insert(def_name.to_string(), index);
        wasm_import_arities.insert(qualified, arity);
        wasm_import_arities.insert(def_name.to_string(), arity);
      }
    }
  }
  let num_imports = host_imports.len() as u32;

  // Collect tags early — needed to embed the string type tag in the __str_new helper.
  // Layout collection includes registered reachable definitions on every boundary, even
  // when their functions are not emitted. Their tags must use the same scope.
  let tag_index = collect_all_tags_from(&fn_defs, Some(&program_data), Some(&reachable_defs), &reachable_extra_exprs);
  if write_output && verbose {
    eprintln!("[wasm] tag index: {tag_index:?}");
  }

  // Collect top-level value defs and defref definitions before building the static pool
  // so both persistent initializers and Dual-Region memory layout are ready before runtime helpers.
  let mut value_imports: HashMap<String, Calcit> = HashMap::new();
  fn expr_evaluates_to_function(expr: &Calcit, program_data: &program::CompiledProgram, visited: &mut HashSet<String>) -> bool {
    let mut current = expr;
    while let Calcit::List(xs) = current
      && matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::AssertType, _)))
      && xs.len() >= 2
    {
      current = &xs[1];
    }
    match current {
      Calcit::Fn { .. } => true,
      Calcit::List(xs) if !xs.is_empty() => match &xs[0] {
        Calcit::Syntax(CalcitSyntax::Defn, _) => true,
        Calcit::Syntax(CalcitSyntax::CoreLet, _) => xs
          .iter()
          .last()
          .is_some_and(|tail| expr_evaluates_to_function(tail, program_data, visited)),
        Calcit::Syntax(CalcitSyntax::If, _) => {
          xs.get(2).is_some_and(|t| expr_evaluates_to_function(t, program_data, visited))
            || xs.get(3).is_some_and(|e| expr_evaluates_to_function(e, program_data, visited))
        }
        Calcit::Fn { info, .. } => info
          .body
          .last()
          .is_some_and(|tail| expr_evaluates_to_function(tail, program_data, visited)),
        Calcit::Import(imp) => {
          let q = format!("{}/{}", imp.ns, imp.def);
          if !visited.insert(q) {
            return false;
          }
          let Some(compiled) = program_data.get(imp.ns.as_ref()).and_then(|f| f.defs.get(imp.def.as_ref())) else {
            return false;
          };
          let schema = CalcitTypeAnnotation::expand_schema_alias(&compiled.schema);
          if matches!(
            schema.as_ref(),
            CalcitTypeAnnotation::Fn(sig) if matches!(CalcitTypeAnnotation::expand_schema_alias(&sig.return_type).as_ref(), CalcitTypeAnnotation::Fn(_))
          ) {
            return true;
          }
          if let Calcit::Fn { info, .. } = &compiled.preprocessed_code {
            return info
              .body
              .last()
              .is_some_and(|tail| expr_evaluates_to_function(tail, program_data, visited));
          }
          false
        }
        Calcit::Symbol { sym, info, .. } => {
          let q = format!("{}/{}", info.at_ns, sym);
          if !visited.insert(q) {
            return false;
          }
          let Some(compiled) = program_data.get(info.at_ns.as_ref()).and_then(|f| f.defs.get(sym.as_ref())) else {
            return false;
          };
          let schema = CalcitTypeAnnotation::expand_schema_alias(&compiled.schema);
          if matches!(
            schema.as_ref(),
            CalcitTypeAnnotation::Fn(sig) if matches!(CalcitTypeAnnotation::expand_schema_alias(&sig.return_type).as_ref(), CalcitTypeAnnotation::Fn(_))
          ) {
            return true;
          }
          if let Calcit::Fn { info, .. } = &compiled.preprocessed_code {
            return info
              .body
              .last()
              .is_some_and(|tail| expr_evaluates_to_function(tail, program_data, visited));
          }
          false
        }
        _ => false,
      },
      _ => false,
    }
  }

  let mut defref_defs: Vec<(String, Option<Calcit>)> = Vec::new();
  let mut defref_fn_valued: HashSet<String> = HashSet::new();
  let mut atom_is_scalar: HashMap<String, bool> = HashMap::new();
  let mut atom_is_scalar_vec: Vec<bool> = Vec::new();
  for ns in &ns_order {
    let Some(file_info) = program_data.get(ns.as_str()) else {
      continue;
    };
    for (def_name, compiled) in deterministic_definition_order(file_info) {
      if !reachable_defs.contains(&(ns.to_string(), def_name.to_string())) {
        continue;
      }
      let qualified = format!("{ns}/{def_name}");
      if matches!(compiled.kind, program::CompiledDefKind::Value | program::CompiledDefKind::LazyValue) {
        value_imports.insert(qualified.clone(), compiled.preprocessed_code.to_owned());
      }
      if let Calcit::List(xs) = &compiled.preprocessed_code
        && matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defref, _)))
      {
        let expanded_schema = CalcitTypeAnnotation::expand_schema_alias(&compiled.schema);
        let is_scalar = matches!(
          expanded_schema.as_ref(),
          CalcitTypeAnnotation::Ref(inner, _) if proven_scalar_kind(&expand_wasm_value_type(inner)).is_some()
        );
        let schema_is_fn = matches!(
          expanded_schema.as_ref(),
          CalcitTypeAnnotation::Ref(inner, _) if matches!(expand_wasm_value_type(inner).as_ref(), CalcitTypeAnnotation::Fn(_))
        );
        let init_expr = xs.get(2).cloned();
        let init_is_fn = schema_is_fn
          || init_expr
            .as_ref()
            .is_some_and(|expr| expr_evaluates_to_function(expr, &program_data, &mut HashSet::new()));
        if init_is_fn {
          defref_fn_valued.insert(qualified.clone());
        }
        atom_is_scalar.insert(qualified.clone(), is_scalar);
        atom_is_scalar_vec.push(is_scalar);
        defref_defs.push((qualified, init_expr));
      }
    }
  }
  let mut extra_pool_exprs: Vec<Calcit> = defref_defs.iter().filter_map(|(_, init)| init.clone()).collect();
  extra_pool_exprs.extend(reachable_extra_exprs.iter().cloned());
  let pool_options = detect_static_pool_options(
    &fn_defs,
    &value_imports,
    &extra_pool_exprs,
    target,
    wasi_http_proxy,
    wasi_command_stdio || wasi_http_stdio,
  );
  let StaticDataAndAtoms {
    string_pool,
    mut string_data_segment,
    mut heap_start,
    mut atom_initial_values,
    atom_globals,
  } = build_static_data_and_atoms(
    &fn_defs,
    &value_imports,
    &tag_index,
    pool_options,
    &defref_defs,
    &reachable_extra_exprs,
  );
  let static_closure_singletons = build_static_closure_singletons(
    &fn_defs,
    &value_imports,
    &defref_defs,
    &defref_fn_valued,
    &reachable_extra_exprs,
    &wasm_import_names,
    &component_import_adapters,
    &tag_index,
    &mut string_data_segment,
    &mut heap_start,
    &mut atom_initial_values,
  );

  let component_types = if boundary == WasmBoundary::Component {
    collect_component_compound_types(&program_data, &fn_defs, &component_import_adapters)?
  } else {
    Vec::new()
  };
  let mut struct_layouts = collect_struct_layouts(
    &program_data,
    &fn_defs,
    &reachable_extra_exprs,
    &component_types,
    &tag_index,
    Some(&reachable_defs),
  )?;
  struct_layouts.serialize_descriptor_table(&mut string_data_segment, &mut heap_start);
  let mut enum_layouts = collect_enum_layouts(
    &program_data,
    &fn_defs,
    &reachable_extra_exprs,
    Some(&reachable_defs),
    reflects_enum_definitions,
  )?;
  enum_layouts.serialize_descriptor_table(&mut string_data_segment, &mut heap_start);
  if reflects_enum_definitions {
    enum_layouts.serialize_identities(&tag_index, &mut string_data_segment, &mut heap_start)?;
  }
  let any_type_table = any_box::collect_any_type_table(&fn_defs, &value_imports, &reachable_extra_exprs);

  let atom_count = atom_initial_values.len() as u32;
  let memory_layout = WasmMemoryLayout::compute(heap_start, atom_count);
  let global_layout = WasmGlobalLayout::compute_with_http_stream(atom_count, boundary == WasmBoundary::Component, wasi_http_streaming);
  let RuntimeFns {
    fns: mut compiled_fns,
    fn_index: mut runtime_fn_index,
    number_format_fn_count,
    math_ops_fn_count,
  } = build_runtime_fns(
    num_imports,
    &memory_layout,
    &global_layout,
    boundary,
    &tag_index,
    &atom_is_scalar_vec,
    (&struct_layouts, &enum_layouts),
  )?;
  if target == WasmTarget::Wasi && boundary == WasmBoundary::Native {
    let fd_write_idx = *index_host_imports(&host_imports)
      .get(&("wasi_snapshot_preview1".into(), "fd_write".into()))
      .expect("WASI fd_write import must be registered");
    let wasi_write_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_write_all".into(), wasi_write_idx);
    compiled_fns.push(build_wasi_write_all_fn(fd_write_idx));
  }

  let (component_cabi_free_index, component_cabi_realloc_index) = if let Some(comp) = global_layout.component {
    let free_index = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__cabi_free".into(), free_index);
    compiled_fns.push(build_cabi_free_fn(comp));
    let realloc_index = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__cabi_realloc".into(), realloc_index);
    compiled_fns.push(build_cabi_realloc_fn(free_index, comp));
    (Some(free_index), Some(realloc_index))
  } else {
    (None, None)
  };

  // Emit __str_new(src_ptr: i32, byte_len: i32) → f64 now that we know the string tag id.
  // This is a runtime helper exported for JS FFI: copies bytes into a tagged heap string.
  let str_tag_id = *tag_index.get("string").expect("string tag must exist") as i32;
  let arena_alloc_idx = *runtime_fn_index
    .get("__rt_arena_alloc")
    .expect("__rt_arena_alloc helper must exist");
  let str_new_idx = num_imports + compiled_fns.len() as u32;
  runtime_fn_index.insert("__str_new".to_string(), str_new_idx);
  compiled_fns.push(build_str_new_fn(str_tag_id, arena_alloc_idx));

  let uses_buffer_to_utf8 = fn_defs.iter().any(|(_, _, _, body)| body.iter().any(expr_uses_buffer_to_utf8));
  if wasi_command_fs_common || wasi_command_stdin || wasi_http_proxy || uses_buffer_to_utf8 {
    let utf8_valid_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_utf8_valid".into(), utf8_valid_idx);
    compiled_fns.push(build_utf8_valid_fn());
  }

  if wasi_command_fs_common {
    let utf8_valid_idx = *runtime_fn_index.get("__rt_utf8_valid").expect("UTF-8 validation helper must exist");
    let route_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_component_route_path".into(), route_idx);
    compiled_fns.push(build_wasi_component_route_path_fn());
    let import_indices = index_host_imports(&host_imports);
    let select_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_component_select_preopen".into(), select_idx);
    compiled_fns.push(build_wasi_component_select_preopen_fn(
      *import_indices
        .get(&("wasi:filesystem/preopens@0.3.1".into(), "get-directories".into()))
        .expect("WASI preopen import must be registered"),
      *import_indices
        .get(&("wasi:filesystem/types@0.3.1".into(), "[resource-drop]descriptor".into()))
        .expect("WASI descriptor drop import must be registered"),
      component_cabi_free_index.expect("Component boundary must install cabi_free"),
      route_idx,
    ));
    let open_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_component_open_at".into(), open_idx);
    let descriptor_module = "wasi:filesystem/types@0.3.1";
    compiled_fns.push(build_wasi_component_open_at_fn(
      select_idx,
      *import_indices
        .get(&(descriptor_module.into(), "[async-lower][method]descriptor.open-at".into()))
        .expect("WASI open-at import must be registered"),
      *import_indices
        .get(&(descriptor_module.into(), "[resource-drop]descriptor".into()))
        .expect("WASI descriptor drop import must be registered"),
      component_cabi_free_index.expect("Component boundary must install cabi_free"),
      component_cabi_realloc_index.expect("Component boundary must install cabi_realloc"),
      component_async_canonical_imports
        .as_ref()
        .expect("WASI async file operations must register canonical lifecycle imports"),
    ));
    let descriptor_import = |name: &str| {
      *import_indices
        .get(&(descriptor_module.into(), name.into()))
        .unwrap_or_else(|| panic!("WASI descriptor import {name} must be registered"))
    };
    if wasi_command_file {
      let read_idx = num_imports + compiled_fns.len() as u32;
      runtime_fn_index.insert("__rt_wasi_component_read_bytes".into(), read_idx);
      compiled_fns.push(build_wasi_component_read_bytes_fn(
        WasiComponentReadImports {
          source: runtime::WasiComponentReadSource::File {
            open: open_idx,
            descriptor_drop: descriptor_import("[resource-drop]descriptor"),
          },
          read_via_stream: descriptor_import("[method]descriptor.read-via-stream"),
          stream_read: descriptor_import("[async-lower][stream-read-0][method]descriptor.read-via-stream"),
          stream_drop: descriptor_import("[stream-drop-readable-0][method]descriptor.read-via-stream"),
          future_read: descriptor_import("[future-read-1][method]descriptor.read-via-stream"),
          future_drop: descriptor_import("[future-drop-readable-1][method]descriptor.read-via-stream"),
          free: component_cabi_free_index.expect("Component boundary must install cabi_free"),
          realloc: component_cabi_realloc_index.expect("Component boundary must install cabi_realloc"),
        },
        component_async_canonical_imports
          .as_ref()
          .expect("WASI async file operations must register canonical lifecycle imports"),
      ));
      let write_idx = num_imports + compiled_fns.len() as u32;
      runtime_fn_index.insert("__rt_wasi_component_write_bytes".into(), write_idx);
      compiled_fns.push(build_wasi_component_write_bytes_fn(
        WasiComponentWriteImports {
          open: open_idx,
          stream_new: descriptor_import("[stream-new-0][method]descriptor.write-via-stream"),
          stream_write: descriptor_import("[stream-write-0][method]descriptor.write-via-stream"),
          stream_drop: descriptor_import("[stream-drop-writable-0][method]descriptor.write-via-stream"),
          write_via_stream: descriptor_import("[method]descriptor.write-via-stream"),
          future_read: descriptor_import("[future-read-1][method]descriptor.write-via-stream"),
          future_drop: descriptor_import("[future-drop-readable-1][method]descriptor.write-via-stream"),
          descriptor_drop: descriptor_import("[resource-drop]descriptor"),
          free: component_cabi_free_index.expect("Component boundary must install cabi_free"),
          realloc: component_cabi_realloc_index.expect("Component boundary must install cabi_realloc"),
        },
        component_async_canonical_imports
          .as_ref()
          .expect("WASI async file operations must register canonical lifecycle imports"),
      ));
    }
    if wasi_command_read_dir {
      let read_dir_idx = num_imports + compiled_fns.len() as u32;
      runtime_fn_index.insert("__rt_wasi_read_dir".into(), read_dir_idx);
      compiled_fns.push(build_wasi_component_read_dir_fn(
        WasiComponentReadDirImports {
          open: open_idx,
          read_directory: descriptor_import("[method]descriptor.read-directory"),
          stream_read: descriptor_import("[async-lower][stream-read-0][method]descriptor.read-directory"),
          stream_drop: descriptor_import("[stream-drop-readable-0][method]descriptor.read-directory"),
          future_read: descriptor_import("[future-read-1][method]descriptor.read-directory"),
          future_drop: descriptor_import("[future-drop-readable-1][method]descriptor.read-directory"),
          descriptor_drop: descriptor_import("[resource-drop]descriptor"),
          utf8_valid: utf8_valid_idx,
          str_compare: *runtime_fn_index
            .get("__rt_str_compare")
            .expect("string comparison helper must exist"),
          free: component_cabi_free_index.expect("Component boundary must install cabi_free"),
          realloc: component_cabi_realloc_index.expect("Component boundary must install cabi_realloc"),
          list_tag: *tag_index.get("list").expect("list tag must exist") as i32,
          string_tag: str_tag_id,
        },
        component_async_canonical_imports
          .as_ref()
          .expect("WASI async file operations must register canonical lifecycle imports"),
      ));
    }
  }
  if wasi_command_wait {
    let wait_for_idx = *index_host_imports(&host_imports)
      .get(&("wasi:clocks/monotonic-clock@0.3.1".into(), "[async-lower]wait-for".into()))
      .expect("WASI 0.3 wait-for import must be registered");
    let wait_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_wait".into(), wait_idx);
    compiled_fns.push(build_wasi_component_wait_fn(
      wait_for_idx,
      component_cabi_realloc_index.expect("Component boundary must install cabi_realloc"),
      component_cabi_free_index.expect("Component boundary must install cabi_free"),
      component_async_canonical_imports
        .as_ref()
        .expect("WASI async wait operations must register canonical lifecycle imports"),
    ));
  }
  if wasi_command_random || wasi_http_random {
    let random_module = if wasi_http_random {
      "wasi:random/random@0.2.12"
    } else {
      "wasi:random/random@0.3.1"
    };
    let get_random_bytes_idx = *index_host_imports(&host_imports)
      .get(&(random_module.into(), "get-random-bytes".into()))
      .expect("WASI random import must be registered");
    let random_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_component_random_get".into(), random_idx);
    compiled_fns.push(build_wasi_component_random_get_fn(
      get_random_bytes_idx,
      component_cabi_realloc_index.expect("Component boundary must install cabi_realloc"),
      component_cabi_free_index.expect("Component boundary must install cabi_free"),
    ));
  }

  if wasi_command_component || (wasi_http_proxy && wasi_http_env) {
    let env_module = if wasi_http_proxy {
      "wasi:cli/environment@0.2.12"
    } else {
      "wasi:cli/environment@0.3.1"
    };
    let environment_idx = *index_host_imports(&host_imports)
      .get(&(env_module.into(), "get-environment".into()))
      .expect("WASI environment import must be registered");
    let get_env_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_get_env".into(), get_env_idx);
    compiled_fns.push(build_wasi_component_get_env_fn(
      environment_idx,
      str_new_idx,
      component_cabi_realloc_index.expect("Component boundary must install cabi_realloc"),
      component_cabi_free_index.expect("Component boundary must install cabi_free"),
    ));
  }

  let (wasi_http_write_all_idx, wasi_http_send_plain_idx) = if wasi_http_proxy {
    let import_indices = index_host_imports(&host_imports);
    let write_all_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_http_write_all".into(), write_all_idx);
    compiled_fns.push(http_proxy::build_wasi_http_write_all_fn(&import_indices));
    let send_plain_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_http_send_plain".into(), send_plain_idx);
    compiled_fns.push(http_proxy::build_wasi_http_send_plain_fn(
      &import_indices,
      &string_pool,
      write_all_idx,
    ));
    (Some(write_all_idx), Some(send_plain_idx))
  } else {
    (None, None)
  };

  if wasi_command_stdin {
    let indices = index_host_imports(&host_imports);
    let import = |name: &str| indices[&("wasi:cli/stdin@0.3.1".into(), name.into())];
    runtime_fn_index.insert("__rt_wasi_component_stdin_bytes".into(), num_imports + compiled_fns.len() as u32);
    compiled_fns.push(build_wasi_component_read_bytes_fn(
      WasiComponentReadImports {
        source: runtime::WasiComponentReadSource::Stdin,
        read_via_stream: import("read-via-stream"),
        stream_read: import("[async-lower][stream-read-0]read-via-stream"),
        stream_drop: import("[stream-drop-readable-0]read-via-stream"),
        future_read: import("[future-read-1]read-via-stream"),
        future_drop: import("[future-drop-readable-1]read-via-stream"),
        free: component_cabi_free_index.expect("stdin needs cabi_free"),
        realloc: component_cabi_realloc_index.expect("stdin needs cabi_realloc"),
      },
      component_async_canonical_imports
        .as_ref()
        .expect("stdin needs canonical lifecycle imports"),
    ));
  }

  let component_buffer_new_index = if boundary == WasmBoundary::Component {
    let buffer_tag_id = *tag_index.get("buffer").expect("buffer tag must exist") as i32;
    let index = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__component_buffer_new".into(), index);
    compiled_fns.push(build_component_buffer_new_fn(buffer_tag_id, arena_alloc_idx));
    Some(index)
  } else {
    None
  };
  let mut component_list_codecs = BTreeMap::new();
  let mut component_struct_codecs = BTreeMap::new();
  let mut component_tuple_codecs = BTreeMap::new();
  let mut component_variant_codecs = BTreeMap::new();
  if let Some(cabi_realloc_index) = component_cabi_realloc_index {
    let buffer_new_index = component_buffer_new_index.expect("Component boundary must install the Buffer constructor");
    let list_tag_id = *tag_index.get("list").expect("list tag must exist") as i32;
    let enum_load_payload_index = *runtime_fn_index
      .get("__rt_enum_load_payload")
      .expect("__rt_enum_load_payload helper must exist");
    let option_from_niche_ptr_index = *runtime_fn_index
      .get("__rt_option_from_niche_ptr")
      .expect("__rt_option_from_niche_ptr helper must exist");
    let option_to_niche_ptr_index = *runtime_fn_index
      .get("__rt_option_to_niche_ptr")
      .expect("__rt_option_to_niche_ptr helper must exist");
    let box_scalar_by_tag_index = runtime_fn_index.get("__rt_box_scalar_by_tag").copied();
    let boxed_extract_scalar_by_tag_index = runtime_fn_index.get("__rt_boxed_extract_scalar_by_tag").copied();
    let enum_tag_id = *tag_index.get("enum").expect("enum tag must exist") as i32;
    for compound_type in component_types {
      let lift_index = num_imports + compiled_fns.len() as u32;
      let lower_index = lift_index + 1;
      match &compound_type {
        ComponentAbiType::List(_) => {
          component_list_codecs.insert(compound_type.clone(), ComponentListCodec { lift_index, lower_index });
          let codecs = ComponentValueCodecs {
            str_new_index: str_new_idx,
            buffer_new_index,
            arena_alloc_index: arena_alloc_idx,
            cabi_realloc_index,
            enum_load_payload_index,
            option_from_niche_ptr_index,
            option_to_niche_ptr_index,
            box_scalar_by_tag_index,
            boxed_extract_scalar_by_tag_index,
            enum_layouts: &enum_layouts,
            list_codecs: &component_list_codecs,
            struct_codecs: &component_struct_codecs,
            tuple_codecs: &component_tuple_codecs,
            variant_codecs: &component_variant_codecs,
          };
          compiled_fns.push(build_component_list_lift_fn(&compound_type, list_tag_id, &codecs));
          compiled_fns.push(build_component_list_lower_fn(&compound_type, cabi_realloc_index, &codecs));
        }
        ComponentAbiType::Tuple(_) => {
          component_tuple_codecs.insert(compound_type.clone(), ComponentTupleCodec { lift_index, lower_index });
          let codecs = ComponentValueCodecs {
            str_new_index: str_new_idx,
            buffer_new_index,
            arena_alloc_index: arena_alloc_idx,
            cabi_realloc_index,
            enum_load_payload_index,
            option_from_niche_ptr_index,
            option_to_niche_ptr_index,
            box_scalar_by_tag_index,
            boxed_extract_scalar_by_tag_index,
            enum_layouts: &enum_layouts,
            list_codecs: &component_list_codecs,
            struct_codecs: &component_struct_codecs,
            tuple_codecs: &component_tuple_codecs,
            variant_codecs: &component_variant_codecs,
          };
          compiled_fns.push(build_component_tuple_lift_fn(&compound_type, list_tag_id, &codecs));
          compiled_fns.push(build_component_tuple_lower_fn(&compound_type, &codecs));
        }
        ComponentAbiType::Struct(record) => {
          let nominal_tag_id = *struct_layouts
            .ids
            .get(&component_struct_identity(record))
            .ok_or_else(|| format!("E_COMPONENT_ABI_STRUCT_TAG: `{}` has no registered identity", record.id))?
            as i32;
          let struct_layout = struct_layouts.layout_by_id(nominal_tag_id as u32)?;
          component_struct_codecs.insert(compound_type.clone(), ComponentStructCodec { lift_index, lower_index });
          let codecs = ComponentValueCodecs {
            str_new_index: str_new_idx,
            buffer_new_index,
            arena_alloc_index: arena_alloc_idx,
            cabi_realloc_index,
            enum_load_payload_index,
            option_from_niche_ptr_index,
            option_to_niche_ptr_index,
            box_scalar_by_tag_index,
            boxed_extract_scalar_by_tag_index,
            enum_layouts: &enum_layouts,
            list_codecs: &component_list_codecs,
            struct_codecs: &component_struct_codecs,
            tuple_codecs: &component_tuple_codecs,
            variant_codecs: &component_variant_codecs,
          };
          compiled_fns.push(build_component_struct_lift_fn(
            &compound_type,
            nominal_tag_id,
            *tag_index.get("struct").expect("struct tag must exist") as i32,
            struct_layout,
            &codecs,
          ));
          compiled_fns.push(build_component_struct_lower_fn(
            &compound_type,
            nominal_tag_id,
            struct_layout,
            &codecs,
          ));
        }
        ComponentAbiType::Option(_) | ComponentAbiType::Result(_, _) => {
          let (family, cases) = match &compound_type {
            ComponentAbiType::Option(_) => ("Option", [("none", 0), ("some", 1)]),
            ComponentAbiType::Result(_, _) => ("Result", [("ok", 1), ("err", 1)]),
            _ => unreachable!(),
          };
          let tag_ids = cases.map(|(tag, _)| tag_index[tag] as i32);
          let mut layout_ids = [0; 2];
          if reflects_enum_definitions {
            let nominal = calcit_core::builtins::core_enum_def(family).map_err(|e| e.to_string())?;
            for (out, (tag, count)) in layout_ids.iter_mut().zip(cases) {
              *out = enum_layouts
                .get_for_def(&nominal, tag, count)
                .ok_or_else(|| format!("missing layout for {family} :{tag}"))?
                .0;
            }
          }
          component_variant_codecs.insert(compound_type.clone(), ComponentVariantCodec { lift_index, lower_index });
          let codecs = ComponentValueCodecs {
            str_new_index: str_new_idx,
            buffer_new_index,
            arena_alloc_index: arena_alloc_idx,
            cabi_realloc_index,
            enum_load_payload_index,
            option_from_niche_ptr_index,
            option_to_niche_ptr_index,
            box_scalar_by_tag_index,
            boxed_extract_scalar_by_tag_index,
            enum_layouts: &enum_layouts,
            list_codecs: &component_list_codecs,
            struct_codecs: &component_struct_codecs,
            tuple_codecs: &component_tuple_codecs,
            variant_codecs: &component_variant_codecs,
          };
          compiled_fns.push(build_component_variant_lift_fn(
            &compound_type,
            tag_ids,
            layout_ids,
            enum_tag_id,
            &codecs,
          ));
          compiled_fns.push(build_component_variant_lower_fn(&compound_type, tag_ids, &codecs));
        }
        ComponentAbiType::Enum(enum_type) => {
          let tag_ids = enum_type
            .variants
            .iter()
            .map(|variant| {
              tag_index.get(&variant.tag).copied().map(|value| value as i32).ok_or_else(|| {
                format!(
                  "E_COMPONENT_ABI_ENUM_TAG: `{}` variant `{}` is missing from the WASM tag index",
                  enum_type.id, variant.tag
                )
              })
            })
            .collect::<Result<Vec<_>, _>>()?;
          component_variant_codecs.insert(compound_type.clone(), ComponentVariantCodec { lift_index, lower_index });
          let codecs = ComponentValueCodecs {
            str_new_index: str_new_idx,
            buffer_new_index,
            arena_alloc_index: arena_alloc_idx,
            cabi_realloc_index,
            enum_load_payload_index,
            option_from_niche_ptr_index,
            option_to_niche_ptr_index,
            box_scalar_by_tag_index,
            boxed_extract_scalar_by_tag_index,
            enum_layouts: &enum_layouts,
            list_codecs: &component_list_codecs,
            struct_codecs: &component_struct_codecs,
            tuple_codecs: &component_tuple_codecs,
            variant_codecs: &component_variant_codecs,
          };
          let layouts = if reflects_enum_definitions {
            let ty = CalcitTypeAnnotation::TypeRef(Arc::from(enum_type.id.as_str()), Arc::new(vec![]));
            let nominal = ty
              .resolve_to_enum()
              .ok_or_else(|| format!("unresolved Component enum {}", enum_type.id))?;
            enum_type
              .variants
              .iter()
              .map(|variant| {
                enum_layouts
                  .get_for_def(&nominal, &variant.tag, variant.payload.len())
                  .ok_or_else(|| format!("missing Component enum layout for {} :{}", enum_type.id, variant.tag))
              })
              .collect::<Result<Vec<_>, _>>()?
          } else {
            Vec::new()
          };
          compiled_fns.push(build_component_enum_lift_fn(
            &compound_type,
            &tag_ids,
            &layouts,
            enum_tag_id,
            &codecs,
          ));
          compiled_fns.push(build_component_enum_lower_fn(&compound_type, &tag_ids, &codecs));
        }
        _ => unreachable!("compound type collector returned a scalar type"),
      }
    }
  }
  let mut component_drop_indices = BTreeMap::new();
  if let Some(cabi_free_index) = component_cabi_free_index {
    for owned_type in collect_component_owned_types(&component_adapters, &component_import_adapters) {
      let index = num_imports + compiled_fns.len() as u32;
      component_drop_indices.insert(owned_type.clone(), index);
      compiled_fns.push(build_component_drop_fn(&owned_type, cabi_free_index, &component_drop_indices));
    }
  }
  if let Some(cabi_realloc_index) = component_cabi_realloc_index {
    let buffer_new_index = component_buffer_new_index.expect("Component boundary must install the Buffer constructor");
    let codecs = ComponentValueCodecs {
      str_new_index: str_new_idx,
      buffer_new_index,
      arena_alloc_index: arena_alloc_idx,
      cabi_realloc_index,
      enum_load_payload_index: *runtime_fn_index
        .get("__rt_enum_load_payload")
        .expect("__rt_enum_load_payload helper must exist"),
      option_from_niche_ptr_index: *runtime_fn_index
        .get("__rt_option_from_niche_ptr")
        .expect("__rt_option_from_niche_ptr helper must exist"),
      option_to_niche_ptr_index: *runtime_fn_index
        .get("__rt_option_to_niche_ptr")
        .expect("__rt_option_to_niche_ptr helper must exist"),
      box_scalar_by_tag_index: runtime_fn_index.get("__rt_box_scalar_by_tag").copied(),
      boxed_extract_scalar_by_tag_index: runtime_fn_index.get("__rt_boxed_extract_scalar_by_tag").copied(),
      enum_layouts: &enum_layouts,
      list_codecs: &component_list_codecs,
      struct_codecs: &component_struct_codecs,
      tuple_codecs: &component_tuple_codecs,
      variant_codecs: &component_variant_codecs,
    };
    for adapter in &component_import_adapters {
      let index = num_imports + compiled_fns.len() as u32;
      let local_name = adapter
        .definition
        .rsplit_once('/')
        .map_or(adapter.definition.as_str(), |(_, name)| name);
      wasm_import_names.insert(adapter.definition.clone(), index);
      wasm_import_names.insert(local_name.to_string(), index);
      wasm_import_arities.insert(adapter.definition.clone(), adapter.source_arity);
      wasm_import_arities.insert(local_name.to_string(), adapter.source_arity);
      if target == WasmTarget::Wasi && adapter.definition == "calcit.core/get-args" {
        runtime_fn_index.insert("__rt_wasi_get_args".into(), index);
      }
      compiled_fns.push(build_component_import_adapter(
        adapter,
        component_async_canonical_imports.as_ref(),
        &component_drop_indices,
        &codecs,
      ));
    }
  }

  if target == WasmTarget::Wasi && boundary == WasmBoundary::Native {
    let import_indices = index_host_imports(&host_imports);
    let wasi_import = |name: &str| {
      *import_indices
        .get(&("wasi_snapshot_preview1".into(), name.into()))
        .unwrap_or_else(|| panic!("WASI {name} import must be registered"))
    };
    let utf8_valid_idx = if let Some(&idx) = runtime_fn_index.get("__rt_utf8_valid") {
      idx
    } else {
      let idx = num_imports + compiled_fns.len() as u32;
      runtime_fn_index.insert("__rt_utf8_valid".into(), idx);
      compiled_fns.push(build_utf8_valid_fn());
      idx
    };
    let wait_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_wait".into(), wait_idx);
    compiled_fns.push(build_wasi_wait_fn(wasi_import("poll_oneoff")));
    let open_path_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_open_path".into(), open_path_idx);
    compiled_fns.push(build_wasi_open_path_fn(
      wasi_import("fd_prestat_get"),
      wasi_import("fd_prestat_dir_name"),
      wasi_import("path_open"),
    ));
    let read_text_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_read_text".into(), read_text_idx);
    compiled_fns.push(build_wasi_read_text_fn(
      open_path_idx,
      wasi_import("fd_filestat_get"),
      wasi_import("fd_read"),
      wasi_import("fd_close"),
      utf8_valid_idx,
      str_tag_id,
    ));
    let read_dir_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_read_dir".into(), read_dir_idx);
    compiled_fns.push(build_wasi_read_dir_fn(
      open_path_idx,
      wasi_import("fd_readdir"),
      wasi_import("fd_close"),
      utf8_valid_idx,
      *runtime_fn_index
        .get("__rt_str_compare")
        .expect("string comparison helper must exist"),
      *tag_index.get("list").expect("list tag must exist") as i32,
      str_tag_id,
    ));
    let write_text_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_write_text".into(), write_text_idx);
    compiled_fns.push(build_wasi_write_text_fn(
      open_path_idx,
      wasi_import("fd_write"),
      wasi_import("fd_close"),
    ));
    let get_args_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_get_args".into(), get_args_idx);
    compiled_fns.push(build_wasi_get_args_fn(
      wasi_import("args_sizes_get"),
      wasi_import("args_get"),
      str_new_idx,
      *tag_index.get("list").expect("list tag must exist") as i32,
    ));
    let get_env_idx = num_imports + compiled_fns.len() as u32;
    runtime_fn_index.insert("__rt_wasi_get_env".into(), get_env_idx);
    compiled_fns.push(build_wasi_get_env_fn(
      wasi_import("environ_sizes_get"),
      wasi_import("environ_get"),
      str_new_idx,
    ));
  }

  // Pad helpers (need str_tag_id for heap allocation).
  let str_pad_left_idx = num_imports + compiled_fns.len() as u32;
  runtime_fn_index.insert("__rt_str_pad_left".to_string(), str_pad_left_idx);
  compiled_fns.push(build_str_pad_left_fn(str_tag_id));

  let str_pad_right_idx = num_imports + compiled_fns.len() as u32;
  runtime_fn_index.insert("__rt_str_pad_right".to_string(), str_pad_right_idx);
  compiled_fns.push(build_str_pad_right_fn(str_tag_id));

  let mut host_imports_map = index_host_imports(&host_imports);
  if boundary == WasmBoundary::Native
    && let Some(native) = global_layout.native
  {
    let wrap_raw_indices: std::collections::BTreeSet<u32> = wasm_import_names.values().copied().collect();
    let mut raw_to_wrapper: HashMap<u32, u32> = HashMap::new();
    for raw_idx in wrap_raw_indices {
      let imp = &host_imports[raw_idx as usize];
      let wrapper_idx = num_imports + compiled_fns.len() as u32;
      compiled_fns.push(build_native_host_import_wrapper(
        &imp.params,
        &imp.results,
        raw_idx,
        native.host_call_depth,
      ));
      raw_to_wrapper.insert(raw_idx, wrapper_idx);
    }
    for idx in wasm_import_names.values_mut() {
      if let Some(&wrapper_idx) = raw_to_wrapper.get(idx) {
        *idx = wrapper_idx;
      }
    }
    for idx in host_imports_map.values_mut() {
      if let Some(&wrapper_idx) = raw_to_wrapper.get(idx) {
        *idx = wrapper_idx;
      }
    }
  }

  let has_trap_writer = wasi_command_stdio || wasi_http_stdio;
  if has_trap_writer {
    runtime_fn_index.insert(TRAP_WRITER.into(), num_imports + compiled_fns.len() as u32);
  }
  // The writer uses the same Component ABI as eprintln and needs the complete
  // compile environment. Its reserved slot immediately precedes all user code.
  let runtime_fn_count = compiled_fns.len() as u32 + u32::from(has_trap_writer);
  let mut export_name_counts: HashMap<String, usize> = HashMap::new();
  for (_, name, _, _) in &fn_defs {
    *export_name_counts.entry(name.clone()).or_insert(0) += 1;
  }
  let calls = static_call_graph(&fn_defs, &export_name_counts);
  let nil_sensitive_defs = collect_sensitive_defs(&fn_defs, &calls, |_, _, _, expr| direct_scalar_type_test(expr));
  let trait_sensitive_defs = collect_sensitive_defs(&fn_defs, &calls, |ns, name, args, expr| {
    let params_and_types = program_data
      .get(ns)
      .and_then(|file| file.defs.get(name))
      .and_then(|compiled| qualified_fn_schema_for_def(compiled, ns))
      .map(|sig| sig.arg_types.clone());
    expr_uses_trait_call_for_def(expr, params_and_types.as_deref(), Some(args))
  });
  let method_sensitive_defs = collect_sensitive_defs(&fn_defs, &calls, |_, _, _, expr| expr_uses_method_call(expr));
  let mut fn_index: HashMap<String, u32> = HashMap::new();
  let mut fn_arity: HashMap<String, u32> = HashMap::new();
  // Track functions with rest args: value is the fixed-arity count (params before `&`).
  // WASM arity for such functions is `fixed_arity + 1` (the rest list pointer).
  let mut fn_has_rest: HashMap<String, u32> = HashMap::new();
  for (name, index) in &wasm_import_names {
    fn_index.insert(name.clone(), *index);
    fn_arity.insert(
      name.clone(),
      *wasm_import_arities.get(name).expect("WASM import arity must be registered"),
    );
  }
  let has_boxed_json_scalars = program_has_boxed_json_scalars(&fn_defs, &value_imports);
  let component_handlers: HashSet<String> = component_adapters
    .iter()
    .flat_map(|adapter| {
      std::iter::once(adapter.definition.clone()).chain(adapter.stream_consumer.iter().map(|c| c.handler_definition.clone()))
    })
    .collect();
  let mut fn_signatures: HashMap<u32, InternalFnSig> = HashMap::new();
  for (i, (ns, name, args, _)) in fn_defs.iter().enumerate() {
    let idx = num_imports + runtime_fn_count + i as u32;
    let qualified = format!("{ns}/{name}");
    fn_index.insert(qualified.clone(), idx);
    fn_index.insert(name.clone(), idx);
    let (arity, rest_fixed) = compute_fn_arity(args);
    fn_arity.insert(qualified.clone(), arity);
    fn_arity.insert(name.clone(), arity);
    if let Some(fixed) = rest_fixed {
      fn_has_rest.insert(qualified.clone(), fixed);
      fn_has_rest.insert(name.clone(), fixed);
    }

    let compiled_def = program_data.get(ns.as_str()).and_then(|file| file.defs.get(name.as_str()));
    let explicit_export = compiled_def.is_some_and(|compiled| is_wasm_export_def(&compiled.preprocessed_code));
    let is_custom_core = ns == "calcit.core"
      && matches!(
        name.as_str(),
        "repeat" | "interleave" | "zipmap" | "intersperse" | "join-string" | "try-parse-json" | "json:parse"
      );
    let is_wasi_init = target == WasmTarget::Wasi && ns == init_ns && name == init_def;
    if matches!(args, CalcitFnArgs::Args(_))
      && !explicit_export
      && !is_custom_core
      && !is_wasi_init
      && !component_handlers.contains(&qualified)
      && let Some(sig) = compiled_def.and_then(|compiled| qualified_fn_schema_for_def(compiled, ns))
      && sig.rest_type.is_none()
      && sig.arg_types.len() == arity as usize
    {
      let native_sig = InternalFnSig {
        params: sig.arg_types.iter().map(NativeValRepr::from_type_annotation).collect(),
        result: NativeValRepr::from_type_annotation(&sig.return_type),
      };
      if native_sig.has_native_slots() {
        fn_signatures.insert(idx, native_sig);
      }
    }
  }

  let open_dynamic_defs: HashSet<String> = fn_defs
    .iter()
    .filter(|(ns, name, _, _)| {
      program_data
        .get(ns.as_str())
        .and_then(|file| file.defs.get(name.as_str()))
        .and_then(|compiled| qualified_fn_schema_for_def(compiled, ns))
        .is_some_and(|sig| sig.arg_types.iter().any(type_evidence::contains_open_dynamic))
    })
    .map(|(ns, name, _, _)| format!("{ns}/{name}"))
    .collect();
  let mut static_fn_defs: HashMap<String, Arc<StaticFnDef>> = HashMap::new();
  for (ns, name, args, body) in &fn_defs {
    let Some(signature) = program_data
      .get(ns.as_str())
      .and_then(|file| file.defs.get(name.as_str()))
      .and_then(|compiled| qualified_fn_schema_for_def(compiled, ns))
    else {
      continue;
    };
    let params = fn_param_names(args);
    let callback_arities = signature
      .arg_types
      .iter()
      .enumerate()
      .filter_map(|(index, annotation)| {
        annotation
          .resolve_to_fn()
          .filter(|callback| callback.rest_type.is_none())
          .map(|callback| (index, callback.arg_types.len()))
          .or_else(|| {
            if nil_type_evidence_is_open(annotation) {
              params
                .get(index)
                .and_then(|param| infer_param_call_arity(param, body))
                .map(|arity| (index, arity))
            } else {
              None
            }
          })
      })
      .collect::<HashMap<_, _>>();
    let (_, rest_fixed) = compute_fn_arity(args);
    let rest_arity = rest_fixed.and_then(|fixed| {
      let fixed = fixed as usize;
      (matches!(args, CalcitFnArgs::MarkedArgs(_)) && fixed + 1 == params.len() && signature.arg_types.len() == fixed).then_some(fixed)
    });
    let mut arg_types = signature.arg_types.clone();
    if rest_arity.is_some() {
      let rest_elem = signature.rest_type.clone().unwrap_or_else(|| DYNAMIC_TYPE.clone());
      arg_types.push(Arc::new(CalcitTypeAnnotation::List(rest_elem)));
    }
    let qualified = format!("{ns}/{name}");
    let open_dynamic_cycle = !open_dynamic_defs.contains(&qualified) && scc_has_open_dynamic(&qualified, &calls, &open_dynamic_defs);
    let carries_open_storage_param = arg_types.iter().any(type_may_carry_open_storage);
    let definition = Arc::new(StaticFnDef {
      // A method target is selected from the actual receiver during emission.
      // Such an edge can close a cycle missing from the static call graph.
      recursive_name: (method_sensitive_defs.contains(&qualified)
        || trait_sensitive_defs.contains(&qualified)
        || ((nil_sensitive_defs.contains(&qualified)
          || open_dynamic_defs.contains(&qualified)
          || open_dynamic_cycle
          || carries_open_storage_param)
          && calls_itself(&qualified, &calls)))
      .then(|| qualified.clone()),
      params,
      body: body.clone(),
      arg_types,
      callback_arities,
      fixed_arity: matches!(args, CalcitFnArgs::Args(_)),
      rest_arity,
      nil_sensitive: nil_sensitive_defs.contains(&qualified),
      trait_sensitive: trait_sensitive_defs.contains(&qualified),
      method_sensitive: method_sensitive_defs.contains(&qualified),
      open_dynamic_cycle,
    });
    static_fn_defs.insert(qualified, definition.clone());
    if export_name_counts.get(name).copied() == Some(1) {
      static_fn_defs.insert(name.clone(), definition);
    }
  }

  let dyn_base_fn_idx = num_imports + runtime_fn_count + fn_defs.len() as u32;
  let next_dyn_fn_idx = Rc::new(RefCell::new(dyn_base_fn_idx));
  let mut closure_registry = closure::ClosureRegistry::new(next_dyn_fn_idx.clone());
  let mut fn_schemas = HashMap::new();
  for (ns, name, _, _) in &fn_defs {
    if let Some(sig) = program_data
      .get(ns.as_str())
      .and_then(|file| file.defs.get(name.as_str()))
      .and_then(|compiled| qualified_fn_schema_for_def(compiled, ns))
    {
      fn_schemas.insert(format!("{ns}/{name}"), sig);
    }
  }
  closure_registry.register_static_singletons(
    &static_closure_singletons,
    &fn_index,
    &fn_arity,
    &fn_has_rest,
    &fn_defs,
    &fn_schemas,
  );
  let wasi_http_stream_ctx = global_layout.wasi_http_stream.map(|globals| http_proxy::WasiHttpStreamContext {
    globals,
    active_turns_global: global_layout.active_turns,
    comp_globals: global_layout
      .component
      .expect("WASI HTTP streaming requires Component memory globals"),
    pers_needs_compact_global: global_layout.persistent.map(|pers| pers.needs_compact),
  });
  let env = WasmCompileEnv {
    instances: Rc::new(RefCell::new(specialization::Instances {
      next: next_dyn_fn_idx.clone(),
      entries: vec![],
    })),
    function_value_dependencies: Rc::default(),
    dyn_traits: Rc::new(RefCell::new(dyn_trait::DynTraitRegistry::new_shared(next_dyn_fn_idx.clone()))),
    closures: Rc::new(RefCell::new(closure_registry)),
    fn_index,
    fn_arity,
    fn_has_rest,
    fn_signatures,
    has_boxed_json_scalars,
    runtime_fn_index,
    tag_index,
    struct_layouts,
    enum_layouts,
    string_pool,
    atom_globals,
    atom_is_scalar,
    value_imports,
    static_fn_defs,
    host_imports: host_imports_map,
    target,
    boundary,
    world,
    wasi_http_stream: wasi_http_stream_ctx,
    any_type_table,
  };
  if has_trap_writer {
    compiled_fns.push(build_trap_writer(&env)?);
  }
  for adapter in &mut component_adapters {
    adapter.target_index = *env
      .fn_index
      .get(&adapter.definition)
      .ok_or_else(|| format!("E_COMPONENT_ABI_TARGET: compiled target `{}` is missing", adapter.definition))?;
    if let Some(consumer) = &mut adapter.stream_consumer {
      consumer.handler_index = *env.fn_index.get(&consumer.handler_definition).ok_or_else(|| {
        format!(
          "E_COMPONENT_STREAM_HANDLER: compiled handler `{}` for `{}` is missing",
          consumer.handler_definition, adapter.definition
        )
      })?;
    }
  }

  let mut unsupported_dependencies = HashMap::new();
  struct NativeExportWrapperSpec {
    export_name: String,
    target_idx: u32,
    arity: usize,
    returns_proven_scalar: bool,
    all_scalar_params: bool,
  }
  let mut native_export_wrappers: Vec<NativeExportWrapperSpec> = Vec::new();
  // Second pass: target failures reject the artifact. Dependency failures keep
  // a trapping slot so preassigned call and table indices remain stable.
  for (ns, def_name, args, body) in &fn_defs {
    let function_signature = program_data
      .get(ns.as_str())
      .and_then(|file| file.defs.get(def_name.as_str()))
      .and_then(|compiled| qualified_fn_schema_for_def(compiled, ns));
    let explicit_export = program_data
      .get(ns.as_str())
      .and_then(|file| file.defs.get(def_name.as_str()))
      .is_some_and(|compiled| is_wasm_export_def(&compiled.preprocessed_code));
    let export_name = if native_export_name_counts.get(def_name).copied().unwrap_or(0) > 1 {
      format!("{ns}/{def_name}")
    } else {
      def_name.clone()
    };
    let stream_export = boundary == WasmBoundary::Component
      && component_adapters
        .iter()
        .any(|adapter| adapter.definition == format!("{ns}/{def_name}") && adapter.stream_consumer.is_some());
    // Scoped stream exports are compiler forms. Their source body is validated above,
    // then replaced by the dedicated adapter so a raw stream handle can never enter
    // the ordinary Calcit numeric ABI.
    let result = if stream_export {
      let (arity, _) = compute_fn_arity(args);
      Ok(CompiledFn {
        export_name: None,
        params: vec![ValType::F64; arity as usize],
        results: vec![ValType::F64],
        locals: vec![],
        instructions: vec![Instruction::Unreachable],
      })
    } else {
      try_custom_def_impl(ns, def_name, &export_name, args, &env)
        .unwrap_or_else(|| compile_fn(ns, &export_name, args, body, function_signature.as_deref(), &env))
    };
    match result {
      Ok(mut func) => {
        // Ordinary `defn` values stay callable inside the module but are not part
        // of the public host ABI. Only explicit `defwasm-export` declarations
        // (and reserved runtime helpers emitted separately) reach the export
        // surface. Component adapters replace the explicit declaration itself,
        // while Native exports are wrapped by thin turn-reset epilogues below.
        if !explicit_export {
          func.export_name = None;
        }
        if boundary == WasmBoundary::Component && explicit_export {
          func.export_name = None;
        }
        if boundary == WasmBoundary::Native
          && explicit_export
          && let Some(exported) = func.export_name.take()
        {
          let arity = func.params.len();
          let returns_proven_scalar = function_signature
            .as_deref()
            .is_some_and(|sig| proven_scalar_kind(&expand_wasm_value_type(&sig.return_type)).is_some());
          let all_scalar_params = arity == 0
            || function_signature.as_deref().is_some_and(|sig| {
              sig.rest_type.is_none()
                && sig.arg_types.len() == arity
                && sig
                  .arg_types
                  .iter()
                  .all(|ty| proven_scalar_kind(&expand_wasm_value_type(ty)).is_some())
            });
          native_export_wrappers.push(NativeExportWrapperSpec {
            export_name: exported,
            target_idx: num_imports + compiled_fns.len() as u32,
            arity,
            returns_proven_scalar,
            all_scalar_params,
          });
        }
        compiled_fns.push(func);
      }
      Err(e) => {
        let qualified = format!("{ns}/{def_name}");
        let deferred_nil_specialization =
          (e.contains("E_WASM_NIL_TYPE_EVIDENCE") || e.contains("E_WASM_SET_ELEMENT_KIND") || e.contains("E_WASM_EDN_TYPE"))
            && !explicit_export
            && env.static_fn_defs.get(&qualified).is_some_and(|definition| {
              definition_requires_nil_specialization(definition) || enum_shape_parameters(definition).next().is_some()
            });
        let deferred_trait_specialization = e.contains("E_WASM_TRAIT_TYPE_EVIDENCE")
          && !explicit_export
          && env
            .static_fn_defs
            .get(&qualified)
            .is_some_and(|definition| definition_requires_trait_specialization(definition));
        let deferred_wasi_capability = target == WasmTarget::Wasi
          && boundary == WasmBoundary::Component
          && (e.starts_with("E_WASI_COMMAND_CAPABILITY:")
            || e.starts_with("E_WASI_HTTP_CAPABILITY:")
            || e.starts_with("E_WASI_REALTIME_CAPABILITY:"));
        if explicit_export
          || (ns == init_ns
            && (def_name == init_def || !(deferred_nil_specialization || deferred_trait_specialization || deferred_wasi_capability)))
        {
          return Err(format!("[wasm] target function {ns}/{def_name} is not compilable: {e}"));
        }
        unsupported_dependencies.insert(num_imports + compiled_fns.len() as u32, (format!("{ns}/{def_name}"), e.clone()));
        if write_output && verbose {
          eprintln!("[wasm] trapping unsupported dependency {ns}/{def_name}: {e}");
        }
        let (arity, _) = compute_fn_arity(args);
        let fallback_idx = num_imports + compiled_fns.len() as u32;
        let fallback_sig = env.fn_signatures.get(&fallback_idx);
        compiled_fns.push(CompiledFn {
          export_name: None,
          params: fallback_sig.map_or_else(|| vec![ValType::F64; arity as usize], InternalFnSig::wasm_params),
          results: vec![fallback_sig.map_or(ValType::F64, |s| s.result.val_type())],
          locals: vec![],
          instructions: vec![Instruction::Unreachable],
        });
      }
    }
  }

  {
    let mut dyn_slots = Vec::new();
    let mut dyn_counts = Vec::new();
    let mut instance_bodies = Vec::new();
    let mut closure_bodies = HashMap::new();
    let mut closure_trampolines = Vec::new();
    // Drain a whole generation so independent functions do not consume depth.
    const MAX_GENERATIONS: usize = 512;
    for generation in 0.. {
      if generation == MAX_GENERATIONS {
        return Err(format!(
          "E_WASM_CALL_SPECIALIZATION: generated functions did not converge within {MAX_GENERATIONS} generations"
        ));
      }
      let dyn_changed = dyn_trait::compile_dyn_trampolines_step(&env, &mut dyn_slots, &mut dyn_counts);
      let closure_changed = closure::compile_closures_step(
        &env,
        compiled_fns
          .iter()
          .enumerate()
          .map(|(offset, body)| (num_imports + offset as u32, body))
          .chain(instance_bodies.iter().map(|(index, body)| (*index, body))),
        &dyn_slots,
        &mut closure_bodies,
        &mut closure_trampolines,
        &mut unsupported_dependencies,
      );
      let instances = env.instances.borrow().entries[instance_bodies.len()..].to_vec();
      if instances.is_empty() && !dyn_changed && !closure_changed {
        break;
      }
      for instance in instances {
        let compiled = specialization::compile_instance(&instance, &env).unwrap_or_else(|error| {
          unsupported_dependencies.insert(instance.index, (instance.qualified.clone(), error));
          CompiledFn {
            export_name: None,
            params: vec![ValType::F64; instance.types.len()],
            results: vec![ValType::F64],
            locals: vec![],
            instructions: vec![Instruction::Unreachable],
          }
        });
        instance_bodies.push((instance.index, compiled));
      }
    }
    let dynamic_fn_count = (*next_dyn_fn_idx.borrow() - dyn_base_fn_idx) as usize;
    let mut dynamic_fns: Vec<Option<CompiledFn>> = vec![None; dynamic_fn_count];
    for (index, body) in instance_bodies {
      dynamic_fns[(index - dyn_base_fn_idx) as usize] = Some(body);
    }
    dyn_trait::finalize_dyn_trampolines(&env, dyn_slots, dyn_base_fn_idx, &mut dynamic_fns, &mut unsupported_dependencies);
    closure::finalize_closures(
      closure_bodies,
      closure_trampolines,
      dyn_base_fn_idx,
      &mut dynamic_fns,
      &mut unsupported_dependencies,
    );
    for (offset, func) in dynamic_fns.into_iter().enumerate() {
      compiled_fns.push(func.unwrap_or_else(|| panic!("dynamic function slot {} was not compiled", dyn_base_fn_idx + offset as u32)));
    }
  }

  if boundary == WasmBoundary::Native && !native_export_wrappers.is_empty() {
    let native = global_layout.native.expect("native turn globals must exist on Native boundary");
    let turn_enter_idx = *env
      .runtime_fn_index
      .get("__rt_turn_enter")
      .expect("__rt_turn_enter helper must exist");
    let turn_end_idx = *env.runtime_fn_index.get("__rt_turn_end").expect("__rt_turn_end helper must exist");
    for spec in native_export_wrappers {
      let mark = spec.arity as u32;
      let saved_turns = mark + 1;
      let mut instructions = vec![
        Instruction::GlobalGet(native.host_call_depth),
        Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)),
        Instruction::GlobalGet(global_layout.active_turns),
        Instruction::Else,
        Instruction::I32Const(0),
        Instruction::End,
        Instruction::LocalSet(saved_turns),
        Instruction::I32Const(if spec.all_scalar_params { 1 } else { 0 }),
        Instruction::Call(turn_enter_idx),
        Instruction::LocalSet(mark),
        Instruction::LocalGet(mark),
        Instruction::LocalGet(saved_turns),
        Instruction::I32Const(if spec.returns_proven_scalar { 0 } else { 1 }),
      ];
      for param_idx in 0..spec.arity {
        instructions.push(Instruction::LocalGet(param_idx as u32));
      }
      instructions.push(Instruction::Call(spec.target_idx));
      instructions.push(Instruction::Call(turn_end_idx));
      compiled_fns.push(CompiledFn {
        export_name: Some(spec.export_name),
        params: vec![ValType::F64; spec.arity],
        results: vec![ValType::F64],
        locals: vec![ValType::I32, ValType::I32],
        instructions,
      });
    }
  }

  if boundary == WasmBoundary::Component {
    let cabi_realloc_index = component_cabi_realloc_index.expect("Component boundary must install cabi_realloc");
    let buffer_new_index = component_buffer_new_index.expect("Component boundary must install the Buffer constructor");
    let turn_enter_idx = *env
      .runtime_fn_index
      .get("__rt_component_turn_enter")
      .expect("__rt_component_turn_enter helper must exist");
    let rewind_to_mark_idx = *env
      .runtime_fn_index
      .get("__rt_component_rewind_to_mark")
      .expect("__rt_component_rewind_to_mark helper must exist");
    let turn_exit_idx = *env
      .runtime_fn_index
      .get("__rt_component_turn_exit")
      .expect("__rt_component_turn_exit helper must exist");
    let export_runtime = ComponentExportRuntime {
      codecs: ComponentValueCodecs {
        str_new_index: str_new_idx,
        buffer_new_index,
        arena_alloc_index: arena_alloc_idx,
        cabi_realloc_index,
        enum_load_payload_index: *env
          .runtime_fn_index
          .get("__rt_enum_load_payload")
          .expect("__rt_enum_load_payload helper must exist"),
        option_from_niche_ptr_index: *env
          .runtime_fn_index
          .get("__rt_option_from_niche_ptr")
          .expect("__rt_option_from_niche_ptr helper must exist"),
        option_to_niche_ptr_index: *env
          .runtime_fn_index
          .get("__rt_option_to_niche_ptr")
          .expect("__rt_option_to_niche_ptr helper must exist"),
        box_scalar_by_tag_index: env.runtime_fn_index.get("__rt_box_scalar_by_tag").copied(),
        boxed_extract_scalar_by_tag_index: env.runtime_fn_index.get("__rt_boxed_extract_scalar_by_tag").copied(),
        enum_layouts: &env.enum_layouts,
        list_codecs: &component_list_codecs,
        struct_codecs: &component_struct_codecs,
        tuple_codecs: &component_tuple_codecs,
        variant_codecs: &component_variant_codecs,
      },
      cabi_free_index: component_cabi_free_index.expect("Component export adapter must install cabi_free"),
      drop_indices: &component_drop_indices,
      turn_enter_index: turn_enter_idx,
      turn_exit_index: turn_exit_idx,
      rewind_to_mark_index: rewind_to_mark_idx,
      comp_globals: global_layout.component.expect("component globals must exist"),
      active_turns_global: global_layout.active_turns,
      pers_needs_compact_global: global_layout.persistent.map(|pers| pers.needs_compact),
    };
    for adapter in &component_adapters {
      if adapter.stream_consumer.is_some() {
        let step_index = num_imports + compiled_fns.len() as u32;
        let [step, entry, callback] = build_component_stream_export(
          adapter,
          component_async_canonical_imports
            .as_ref()
            .expect("stream export must register async lifecycle imports"),
          component_stackless_canonical_imports
            .as_ref()
            .expect("stream export must register callback lifecycle imports"),
          buffer_new_index,
          component_cabi_free_index.expect("stream export must install cabi_free"),
          cabi_realloc_index,
          step_index,
          &global_layout,
          turn_enter_idx,
          turn_exit_idx,
        );
        compiled_fns.push(step);
        compiled_fns.push(entry);
        compiled_fns.push(callback);
      } else if let Some(import_definition) = &adapter.stackless_tail_import {
        let imported = component_import_adapters
          .iter()
          .find(|imported| &imported.definition == import_definition)
          .expect("stackless tail import must reference a collected Component import");
        let [entry, callback] = build_component_stackless_tail_export(
          adapter,
          imported,
          component_async_canonical_imports
            .as_ref()
            .expect("stackless tail export must register async lifecycle imports"),
          component_stackless_canonical_imports
            .as_ref()
            .expect("stackless tail export must register callback lifecycle imports"),
          component_cabi_free_index.expect("stackless tail export must install cabi_free"),
          cabi_realloc_index,
          &component_drop_indices,
          turn_enter_idx,
          turn_exit_idx,
        );
        compiled_fns.push(entry);
        compiled_fns.push(callback);
      } else {
        compiled_fns.push(build_component_export_adapter(adapter, &export_runtime));
      }
      if component_export_needs_post_return(adapter) {
        compiled_fns.push(build_component_post_return_fn(
          adapter,
          component_cabi_free_index.expect("memory-owning Component exports must install cabi_free"),
          &component_drop_indices,
          turn_exit_idx,
        ));
      }
    }
  }

  if target == WasmTarget::Wasi && !wasi_realtime {
    let qualified_init = format!("{init_ns}/{init_def}");
    let init_index = env
      .fn_index
      .get(&qualified_init)
      .copied()
      .ok_or_else(|| format!("E_WASM_TARGET: WASI entry `{qualified_init}` was not compiled"))?;
    if boundary == WasmBoundary::Component {
      reject_reachable_wasm_dependencies(
        &compiled_fns,
        num_imports,
        init_index,
        &unsupported_dependencies,
        &env.function_value_dependencies.borrow(),
        true,
      )?;
    }
    if wasi_http_proxy {
      let layout_info = http_proxy::resolve_wasi_http_layout_info(&program_data, &env.struct_layouts)?;
      let comp_globals = global_layout
        .component
        .expect("WASI HTTP proxy Component boundary must install Component memory globals");
      compiled_fns.push(http_proxy::build_wasi_http_incoming_handler_fn(
        init_index,
        wasi_http_write_all_idx.expect("WASI HTTP proxy must emit write-all helper"),
        wasi_http_send_plain_idx.expect("WASI HTTP proxy must emit send-plain helper"),
        &layout_info,
        &env.host_imports,
        &env.runtime_fn_index,
        &env.tag_index,
        &env.string_pool,
        global_layout.active_turns,
        comp_globals,
        global_layout.wasi_http_stream,
      ));
    } else {
      let init_arity = env.fn_arity.get(&qualified_init).copied().unwrap_or(0);
      if init_arity != 0 {
        return Err(format!(
          "E_WASM_TARGET: WASI command entry `{qualified_init}` must take no arguments, got {init_arity}"
        ));
      }
      let component_command = boundary == WasmBoundary::Component;
      compiled_fns.push(CompiledFn {
        export_name: Some(if component_command && wasi_command_stackful {
          "[async-lift-stackful]wasi:cli/run@0.3.1#run".into()
        } else if component_command {
          "wasi:cli/run@0.3.1#run".into()
        } else {
          "_start".into()
        }),
        params: vec![],
        results: if component_command && !wasi_command_stackful {
          vec![ValType::I32]
        } else {
          vec![]
        },
        locals: vec![],
        instructions: if component_command && wasi_command_stackful {
          vec![
            Instruction::Call(init_index),
            Instruction::Drop,
            Instruction::I32Const(0),
            Instruction::Call(
              *index_host_imports(&host_imports)
                .get(&("[export]wasi:cli/run@0.3.1".into(), "[task-return]run".into()))
                .expect("stdio command must register task return"),
            ),
          ]
        } else if component_command {
          vec![Instruction::Call(init_index), Instruction::Drop, Instruction::I32Const(0)]
        } else {
          vec![Instruction::Call(init_index), Instruction::Drop]
        },
      });
    }
    if boundary == WasmBoundary::Component {
      prune_unreachable_wasi_component_fns(&mut compiled_fns, num_imports, init_index);
    }
  } else if wasi_realtime {
    let qualified_init = format!("{init_ns}/{init_def}");
    let init_index = env.fn_index.get(&qualified_init).copied().unwrap_or(num_imports);
    prune_unreachable_wasi_component_fns(&mut compiled_fns, num_imports, init_index);
  }

  if compiled_fns.is_empty() {
    return Err("no functions could be compiled to WASM".into());
  }

  // Validate actual emitted calls from the configured entry and public exports.
  // Unreferenced dependency slots may remain traps without rejecting the target.
  if let Some(&entry) = env.fn_index.get(&format!("{init_ns}/{init_def}")) {
    reject_reachable_wasm_dependencies(
      &compiled_fns,
      num_imports,
      entry,
      &unsupported_dependencies,
      &env.function_value_dependencies.borrow(),
      false,
    )
    .map_err(|reason| format!("{reason} (entry `{init_ns}/{init_def}`)"))?;
  }
  for (index, function) in compiled_fns.iter().enumerate() {
    if function.export_name.is_some() {
      reject_reachable_wasm_dependencies(
        &compiled_fns,
        num_imports,
        num_imports + index as u32,
        &unsupported_dependencies,
        &env.function_value_dependencies.borrow(),
        false,
      )
      .map_err(|reason| format!("{reason} (export `{}`)", function.export_name.as_deref().unwrap_or_default()))?;
    }
  }

  debug_assert!(
    !compiled_fns
      .iter()
      .any(|f| f.instructions.iter().any(|i| matches!(i, Instruction::CallIndirect { .. }))),
    "emitted WASM module must not contain CallIndirect instructions"
  );

  // Build module using wasm-encoder
  let wasm_bytes = build_wasm_module(
    &compiled_fns,
    &host_imports,
    heap_start,
    &string_data_segment,
    &atom_initial_values,
    str_tag_id,
    ModuleFunctionLayout {
      number_format_fn_count,
      math_ops_fn_count,
      memory_layout,
      global_layout,
      function_names: vec![(env.runtime_fn_index[LIST_BOUNDS_TRAP], LIST_BOUNDS_TRAP)],
      prune_unused_imports: true,
    },
  )?;

  let wasm_bytes = if target == WasmTarget::Wasi && boundary == WasmBoundary::Component && !emit_core {
    match world {
      WasiWorld::Command => calcit_bindgen::package_wasi_command(&wasm_bytes)?,
      WasiWorld::Http => http_outgoing::package_wasi_http_component(wasm_bytes, !component_import_adapters.is_empty())?,
      WasiWorld::Realtime => realtime_server::package_realtime_component(wasm_bytes)?,
    }
  } else {
    wasm_bytes
  };
  if !write_output {
    return Ok(());
  }
  let wasm_file = if let Some(file_path) = output_file {
    if let Some(parent) = file_path.parent().filter(|parent| !parent.as_os_str().is_empty())
      && !parent.exists()
    {
      fs::create_dir_all(parent).map_err(|e| format!("failed to create dir: {e}"))?;
    }
    file_path
  } else {
    let out_path = Path::new(emit_path);
    if !out_path.exists() {
      fs::create_dir_all(out_path).map_err(|e| format!("failed to create dir: {e}"))?;
    }
    out_path.join("program.wasm")
  };
  fs::write(&wasm_file, &wasm_bytes).map_err(|e| format!("failed to write WASM: {e}"))?;
  println!("wrote WASM to: {}", wasm_file.display());

  Ok(())
}

/// Intermediate representation of a compiled function before encoding.
#[derive(Clone)]
pub(crate) struct CompiledFn {
  export_name: Option<String>,
  pub(crate) params: Vec<ValType>,
  pub(crate) results: Vec<ValType>,
  /// All local variables (including temporaries), indexed by declaration order
  pub(crate) locals: Vec<ValType>,
  /// Instruction sequence for the function body
  pub(crate) instructions: Vec<Instruction<'static>>,
}

pub(crate) fn compile_number_parse_slice(base: u32, scratch: i32) -> [CompiledFn; 3] {
  [
    runtime::build_rt_bigint_mul_add(),
    runtime::build_rt_parse_float_midpoint_in_scratch(base, scratch),
    runtime::build_rt_parse_float_from_slice(base + 1),
  ]
}

pub(crate) fn compile_number_parse_slice_validator() -> CompiledFn {
  runtime::build_rt_parse_float_valid_from_slice()
}

/// Internal unboxed WASM value representation for closed scalars, integer
/// refinements, and known non-null heap pointers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum NativeValRepr {
  F64,
  BoolI32,
  TagI32,
  UnitI32,
  Int32S,
  UInt32,
  Int64S,
  UInt64,
  HeapPtrI32,
}

impl NativeValRepr {
  pub(super) fn val_type(self) -> ValType {
    match self {
      Self::F64 => ValType::F64,
      Self::Int64S | Self::UInt64 => ValType::I64,
      Self::BoolI32 | Self::TagI32 | Self::UnitI32 | Self::Int32S | Self::UInt32 | Self::HeapPtrI32 => ValType::I32,
    }
  }

  pub(super) fn from_type_annotation(annotation: &Arc<CalcitTypeAnnotation>) -> Self {
    let expanded = expand_wasm_value_type(annotation);
    match expanded.as_ref() {
      CalcitTypeAnnotation::Bool => Self::BoolI32,
      CalcitTypeAnnotation::Tag => Self::TagI32,
      CalcitTypeAnnotation::Unit => Self::UnitI32,
      CalcitTypeAnnotation::Numeric(refinement) => match refinement {
        CalcitNumericRefinement::Int8 | CalcitNumericRefinement::Int16 | CalcitNumericRefinement::Int32 => Self::Int32S,
        CalcitNumericRefinement::UInt8
        | CalcitNumericRefinement::UInt16
        | CalcitNumericRefinement::UInt32
        | CalcitNumericRefinement::Char => Self::UInt32,
        CalcitNumericRefinement::Int64 => Self::Int64S,
        CalcitNumericRefinement::UInt64 => Self::UInt64,
        CalcitNumericRefinement::Float32 | CalcitNumericRefinement::Float64 => Self::F64,
      },
      CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Buffer
      | CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Tuple(_)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Struct(_, _)
      | CalcitTypeAnnotation::StructValue(_)
      | CalcitTypeAnnotation::Enum(_, _)
      | CalcitTypeAnnotation::EnumValue(_)
      | CalcitTypeAnnotation::AnonymousEnum
      | CalcitTypeAnnotation::Any => Self::HeapPtrI32,
      CalcitTypeAnnotation::TypeRef(_, _) if expanded.resolve_to_struct().is_some() || expanded.resolve_to_enum().is_some() => {
        Self::HeapPtrI32
      }
      _ => Self::F64,
    }
  }
}

/// Native WASM calling convention for internal fixed-arity functions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InternalFnSig {
  pub params: Vec<NativeValRepr>,
  pub result: NativeValRepr,
}

impl InternalFnSig {
  pub(super) fn has_native_slots(&self) -> bool {
    self.result != NativeValRepr::F64 || self.params.iter().any(|repr| *repr != NativeValRepr::F64)
  }

  pub(super) fn wasm_params(&self) -> Vec<ValType> {
    self.params.iter().map(|r| r.val_type()).collect()
  }
}

/// Qualify short nominal type references in a definition's schema before inspecting its
/// signature for WASM lowering so same-namespace struct/enum names resolve cleanly.
fn qualified_fn_schema(schema: &Arc<CalcitTypeAnnotation>, ns: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
  calcit_core::calcit::type_refs::qualify_namespace_type_refs(schema.clone(), ns).resolve_to_fn()
}

/// Read the qualified function signature from the definition's schema, falling back to
/// an explicit inline `hint-fn` form when the test or snippet leaves `CompiledDef.schema` open.
fn qualified_fn_schema_for_def(compiled: &program::CompiledDef, ns: &str) -> Option<Arc<CalcitFnTypeAnnotation>> {
  if let Some(sig) = qualified_fn_schema(&compiled.schema, ns) {
    return Some(sig);
  }
  let (_, body) = extract_fn_parts(&compiled.preprocessed_code).ok()?;
  let hint_ann = body
    .iter()
    .find_map(|form| CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, &[]))?;
  qualified_fn_schema(&hint_ann, ns)
}

#[derive(Clone)]
struct WasmCompileEnv {
  /// Function values actually emitted, keyed by their containing function index.
  instances: Rc<RefCell<specialization::Instances>>,
  function_value_dependencies: FunctionValueDependencies,
  fn_index: HashMap<String, u32>,
  fn_arity: HashMap<String, u32>,
  fn_has_rest: HashMap<String, u32>,
  /// Internal native signatures keyed by WASM function index.
  fn_signatures: HashMap<u32, InternalFnSig>,
  /// Whether any user-reachable definition may construct heap-boxed JSON scalars.
  has_boxed_json_scalars: bool,
  runtime_fn_index: HashMap<String, u32>,
  tag_index: HashMap<String, u32>,
  struct_layouts: StructLayouts,
  enum_layouts: EnumLayouts,
  any_type_table: any_box::AnyTypeTable,
  string_pool: HashMap<String, u32>,
  /// Qualified atom name → mutable global slot and static first-class Ref handle.
  atom_globals: HashMap<String, static_data::GlobalRef>,
  /// qualified atom name ("ns/def") → whether its Ref inner type is a proven scalar
  atom_is_scalar: HashMap<String, bool>,
  /// qualified value name ("ns/def") → preprocessed expression for inlining.
  value_imports: HashMap<String, Calcit>,
  /// Statically resolved function definitions available for closure-argument specialization.
  static_fn_defs: HashMap<String, Arc<StaticFnDef>>,
  /// Registry for object-safe `(Dyn Trait)` fat pointers and `BrTable` dispatch trampolines.
  dyn_traits: Rc<RefCell<dyn_trait::DynTraitRegistry>>,
  /// Registry for static closure singletons, lifted closure bodies, and `__closure_call_<arity>` trampolines.
  closures: Rc<RefCell<closure::ClosureRegistry>>,
  /// Target-approved host imports keyed by `(module, field)`.
  host_imports: HashMap<(String, String), u32>,
  /// Selected output ABI. Surface Calcit calls stay target-independent.
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
  wasi_http_stream: Option<http_proxy::WasiHttpStreamContext>,
}

fn extract_fn_parts(code: &Calcit) -> Result<(CalcitFnArgs, Vec<Calcit>), String> {
  let Calcit::List(items) = code else {
    return Err(format!("expected preprocessed defn list, got: {code}"));
  };
  match (items.first(), items.get(1), items.get(2)) {
    (
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)),
      Some(Calcit::Symbol { .. }),
      Some(Calcit::List(args)),
    ) => {
      let raw_args = get_raw_args_fn(args)?;
      Ok((raw_args, items.drop_left().drop_left().drop_left().to_vec()))
    }
    _ => Err(format!("expected preprocessed defn form, got: {code}")),
  }
}

fn is_wasm_export_def(code: &Calcit) -> bool {
  matches!(code, Calcit::List(xs) if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::DefWasmExport, _))))
}

fn must_reject_extraction_failure(init_ns: &str, ns: &str, code: &Calcit) -> bool {
  ns == init_ns || is_wasm_export_def(code)
}

fn is_wasm_import_def(code: &Calcit) -> bool {
  matches!(code, Calcit::List(xs) if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _))))
}

/// A WASM import is a function-shaped definition whose first two body forms are
/// literal module and field names, for example:
/// `defwasm-import host-upper (text) |host |upper`.
fn parse_wasm_import_def(code: &Calcit) -> Option<(String, String, CalcitFnArgs)> {
  let Calcit::List(xs) = code else {
    return None;
  };
  if !matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _))) {
    return None;
  }
  let Calcit::List(args) = xs.get(2)? else {
    return None;
  };
  let args = get_raw_args_fn(args).ok()?;
  // Preprocessing prepends a `hint-fn` form for a declared schema. Apart from
  // that internal annotation, the declaration body is exactly two strings.
  let body: Vec<&Calcit> = xs
    .iter()
    .skip(3)
    .filter(|item| !calcit_core::builtins::syntax::is_function_metadata_hint(item))
    .collect();
  let [Calcit::Str(module), Calcit::Str(name)] = body.as_slice() else {
    return None;
  };
  Some((module.to_string(), name.to_string(), args))
}

fn wasm_import_arity(args: &CalcitFnArgs) -> Result<u32, String> {
  match args {
    CalcitFnArgs::Args(names) => Ok(names.len() as u32),
    CalcitFnArgs::MarkedArgs(labels) => {
      if labels.iter().any(|label| matches!(label, CalcitArgLabel::RestMark)) {
        return Err("rest parameters are not supported for defwasm-import".into());
      }
      Ok(labels.iter().filter(|label| matches!(label, CalcitArgLabel::Idx(_))).count() as u32)
    }
  }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum OpenStorage {
  #[default]
  Unspecified,
  RawScalar,
  Boxed,
  List(Arc<[Self]>),
  ListOf(Box<Self>),
  Variant(Arc<str>, Arc<[Self]>),
  MapValues(Box<Self>),
}

impl OpenStorage {
  fn common(mut items: impl Iterator<Item = Self>) -> Option<Self> {
    items.try_fold(Self::Unspecified, |acc, item| acc.join(&item))
  }

  fn literal_scalar(value: &Calcit) -> bool {
    matches!(
      value,
      Calcit::Nil | Calcit::Unit | Calcit::Number(_) | Calcit::Bool(_) | Calcit::Tag(_)
    )
  }

  fn map_value_storage(values: &[WasmTypeEvidence], all_literals: bool, named_fields: bool) -> Option<Self> {
    if !values.is_empty() && all_literals {
      let first = proven_scalar_kind(&expand_wasm_value_type(&values[0].annotation));
      if first.is_some()
        && values
          .iter()
          .all(|v| proven_scalar_kind(&expand_wasm_value_type(&v.annotation)) == first)
      {
        return Some(Self::RawScalar);
      }
    }
    let mut kind = None;
    let mut heterogeneous = false;
    let mut scalar_kind = None;
    let mut multiple_scalar_kinds = false;
    let mut has_nil_bool_unit = false;
    for value in values {
      let ty = expand_wasm_value_type(value.scalar_origin.as_ref().unwrap_or(&value.annotation));
      if let Some(proven) = proven_disjoint_value_kind(&ty) {
        heterogeneous |= kind.is_some_and(|first| first != proven);
        kind.get_or_insert(proven);
        if let Some(sk) = proven_scalar_kind(&ty) {
          multiple_scalar_kinds |= scalar_kind.is_some_and(|first| first != sk);
          scalar_kind.get_or_insert(sk);
          has_nil_bool_unit |= matches!(sk, "nil" | "bool" | "unit");
        }
      } else {
        return Self::common(values.iter().map(|v| v.storage.clone()));
      }
    }
    // Named Tag-keyed records without colliding scalar kinds (`nil`/`bool`/`unit`
    // or multiple scalar families) stay unboxed to match `encode-map-as` field
    // equality, while colliding scalar/open maps or un-unboxable Boxed values box all entries.
    if named_fields
      && !multiple_scalar_kinds
      && !has_nil_bool_unit
      && !values.iter().any(|v| {
        v.storage == Self::Boxed
          && proven_scalar_kind(&expand_wasm_value_type(v.scalar_origin.as_ref().unwrap_or(&v.annotation))).is_none()
      })
    {
      return Some(Self::Unspecified);
    }
    if heterogeneous && scalar_kind.is_some() {
      Some(Self::Boxed)
    } else {
      Self::common(values.iter().map(|v| v.storage.clone()))
    }
  }

  fn map_has_boxed_values(&self) -> bool {
    matches!(self, Self::MapValues(value) if **value == Self::Boxed)
  }

  fn has_boxed_slots(&self) -> bool {
    match self {
      Self::Boxed => true,
      Self::List(slots) | Self::Variant(_, slots) => slots.iter().any(Self::has_boxed_slots),
      Self::ListOf(item) | Self::MapValues(item) => item.has_boxed_slots(),
      Self::RawScalar | Self::Unspecified => false,
    }
  }

  fn join(&self, other: &Self) -> Option<Self> {
    if self == other {
      return Some(self.clone());
    }
    match (self, other) {
      (Self::Unspecified, Self::List(slots)) | (Self::List(slots), Self::Unspecified) => {
        let item = Self::common(slots.iter().cloned())?;
        Some(if item == Self::Unspecified {
          Self::Unspecified
        } else {
          Self::ListOf(Box::new(item))
        })
      }
      (Self::Unspecified, known) | (known, Self::Unspecified) => Some(if matches!(known, Self::Boxed) {
        known.clone()
      } else {
        Self::Unspecified
      }),
      (Self::Boxed, _) | (_, Self::Boxed) => Some(Self::Boxed),
      (Self::List(left), Self::List(right)) if left.len() == right.len() => {
        let slots = left.iter().zip(right.iter()).map(|(a, b)| a.join(b)).collect::<Option<Vec<_>>>()?;
        Some(Self::List(slots.into()))
      }
      (Self::List(left), Self::List(right)) => {
        let l_item = Self::common(left.iter().cloned())?;
        let r_item = Self::common(right.iter().cloned())?;
        let item = l_item.join(&r_item)?;
        Some(if item == Self::Unspecified {
          Self::Unspecified
        } else {
          Self::ListOf(Box::new(item))
        })
      }
      (Self::ListOf(left), Self::ListOf(right)) => {
        let item = left.join(right)?;
        Some(if item == Self::Unspecified {
          Self::Unspecified
        } else {
          Self::ListOf(Box::new(item))
        })
      }
      (Self::MapValues(left), Self::MapValues(right)) => {
        let item = left.join(right)?;
        Some(if item == Self::Unspecified {
          Self::Unspecified
        } else {
          Self::MapValues(Box::new(item))
        })
      }
      (Self::List(slots), Self::ListOf(item)) | (Self::ListOf(item), Self::List(slots)) => {
        let collapsed = Self::common(slots.iter().cloned())?;
        let joined = collapsed.join(item)?;
        Some(if joined == Self::Unspecified {
          Self::Unspecified
        } else {
          Self::ListOf(Box::new(joined))
        })
      }
      (Self::Variant(lt, ls), Self::Variant(rt, rs)) if lt == rt && ls.len() == rs.len() => {
        let fields = ls.iter().zip(rs.iter()).map(|(a, b)| a.join(b)).collect::<Option<Vec<_>>>()?;
        Some(Self::variant(lt, fields))
      }
      (Self::Variant(..), Self::Variant(..)) => Some(Self::Unspecified),
      _ => None,
    }
  }

  fn variant(tag: &str, fields: Vec<Self>) -> Self {
    if fields.iter().all(|field| *field == Self::Unspecified) {
      Self::Unspecified
    } else {
      Self::Variant(Arc::from(tag), fields.into())
    }
  }

  fn field(&self, tag: &str, index: usize) -> Self {
    match self {
      Self::Variant(known, fields) if known.as_ref() == tag => fields.get(index).cloned().unwrap_or_default(),
      _ => Self::Unspecified,
    }
  }

  fn item(&self, index: &Calcit) -> Self {
    if *self == Self::Boxed {
      return Self::Boxed;
    }
    if let Self::ListOf(item) = self {
      return *item.clone();
    }
    let Self::List(items) = self else { return Self::Unspecified };
    if let Calcit::Number(n) = index {
      if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 {
        return items.get(*n as usize).cloned().unwrap_or_default();
      }
    } else if let Some(first) = items.first()
      && items.iter().all(|slot| slot == first)
    {
      return first.clone();
    }
    Self::Unspecified
  }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EnumSlotEvidence {
  aggregate_storage: OpenStorage,
  ty: Arc<CalcitTypeAnnotation>,
  // A declared Dynamic payload is boxed by its named constructor.
  boxed_by_constructor: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum EnumConstructorShape {
  Fixed {
    tag: Option<Arc<str>>,
    slots: Vec<EnumSlotEvidence>,
  },
  ByTag(BTreeMap<Arc<str>, Vec<EnumSlotEvidence>>),
}

impl EnumConstructorShape {
  // Positional projections need one shared layout before the tag is matched.
  fn fixed_slots(&self) -> Option<&[EnumSlotEvidence]> {
    match self {
      Self::Fixed { slots, .. } => Some(slots),
      Self::ByTag(_) => None,
    }
  }

  fn has_boxed_scalar(&self) -> bool {
    let boxed = |slots: &[EnumSlotEvidence]| {
      slots
        .iter()
        .any(|field| field.boxed_by_constructor && proven_scalar_kind(&expand_wasm_value_type(&field.ty)).is_some())
    };
    match self {
      Self::Fixed { slots, .. } => boxed(slots),
      Self::ByTag(variants) => variants.values().any(|slots| boxed(slots)),
    }
  }

  fn merge_tagged(&self, other: &Self) -> Option<Self> {
    let mut layouts = BTreeMap::new();
    let mut insert = |tag: &Arc<str>, slots: &Vec<EnumSlotEvidence>| {
      if let Some(existing) = layouts.get(tag) {
        return existing == slots;
      }
      layouts.insert(tag.clone(), slots.clone());
      true
    };
    for shape in [self, other] {
      match shape {
        Self::Fixed { tag: Some(tag), slots } if insert(tag, slots) => {}
        Self::ByTag(variants) if variants.iter().all(|(tag, slots)| insert(tag, slots)) => {}
        _ => return None,
      }
    }
    Some(Self::ByTag(layouts))
  }

  /// Keep wildcard and arity handling intact unless every possible tag has an exact arm.
  fn retain_branches(&self, branches: &mut Vec<&Calcit>) {
    let exact_arm = |tag: &str, arity: usize| {
      branches.iter().position(|branch| {
        matches!(branch, Calcit::List(pair) if pair.len() == 2 && matches!(&pair[0],
        Calcit::List(pattern) if pattern.len() == arity && matches!(pattern.first(), Some(Calcit::Tag(t)) if t.ref_str() == tag)))
      })
    };
    let indices = match self {
      Self::Fixed { tag: Some(tag), slots } => exact_arm(tag, slots.len()).map(|i| vec![i]),
      Self::ByTag(layouts) => layouts
        .iter()
        .map(|(tag, slots)| exact_arm(tag, slots.len()))
        .collect::<Option<Vec<_>>>(),
      Self::Fixed { tag: None, .. } => None,
    };
    if let Some(mut indices) = indices {
      indices.sort_unstable();
      *branches = indices.into_iter().map(|i| branches[i]).collect();
    }
  }

  fn known_payload(&self, tag: &str, index: usize) -> Option<&EnumSlotEvidence> {
    let slots = match self {
      Self::Fixed { tag: Some(known), slots } if known.as_ref() == tag => slots,
      Self::ByTag(variants) => variants.get(tag)?,
      _ => return None,
    };
    let slot = slots.get(index + 1)?;
    let ty = expand_wasm_value_type(&slot.ty);
    // A concrete heap payload is already a pointer, including in a generic field.
    // A scalar needs the named constructor's explicit boxing proof before decoding.
    (proven_disjoint_value_kind(&ty).is_some()
      && (slot.boxed_by_constructor || ContainerSlotKind::from_type_annotation(&ty) == ContainerSlotKind::ExactHeapPtr))
      .then_some(slot)
  }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LiteralField {
  ty: Arc<CalcitTypeAnnotation>,
  fields: Option<Arc<BTreeMap<String, LiteralField>>>,
  boxed_storage: bool,
}

impl LiteralField {
  fn is_boxable(&self) -> bool {
    self.boxed_storage
      || type_is_boxable_closed(&self.ty)
      || self
        .fields
        .as_ref()
        .is_some_and(|fields| !fields.is_empty() && fields.values().all(Self::is_boxable))
  }
}

fn literal_fields_are_boxable(fields: Option<&Arc<BTreeMap<String, LiteralField>>>) -> bool {
  fields.is_some_and(|fs| !fs.is_empty() && fs.values().all(LiteralField::is_boxable))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ListConstructors {
  AtIndex(usize, Box<Self>),
  RowsByTag(Arc<BTreeMap<String, [LiteralField; 2]>>),
  Row(Arc<[LiteralField; 2]>),
  Empty,
  EnumElements(Arc<(Arc<CalcitTypeAnnotation>, EnumConstructorShape)>),
}

impl ListConstructors {
  // A constructed empty list contributes no element to the result.
  fn join(left: Option<&Self>, right: Option<&Self>) -> Option<Self> {
    match (left, right) {
      (Some(Self::Empty), other) | (other, Some(Self::Empty)) => other.cloned(),
      (left, right) if left == right => left.cloned(),
      (Some(Self::EnumElements(a)), Some(Self::EnumElements(b))) if expand_wasm_value_type(&a.0) == expand_wasm_value_type(&b.0) => {
        Some(Self::EnumElements(Arc::new((a.0.clone(), a.1.merge_tagged(&b.1)?))))
      }
      _ => None,
    }
  }
}

#[derive(Clone, Eq)]
struct WasmTypeEvidence {
  /// Scalar members of this open value use their tagged heap representation.
  storage: OpenStorage,
  literal_fields: Option<Arc<BTreeMap<String, LiteralField>>>,
  annotation: Arc<CalcitTypeAnnotation>,
  /// Retains encoded-struct or uninhabited-enum constructor hints for map codec passes.
  codec_hint: Option<Arc<CalcitTypeAnnotation>>,
  /// Retains concrete element/key types for Set and Map literals widened to open Set/Map contracts.
  set_member_types: Option<Vec<Arc<CalcitTypeAnnotation>>>,
  /// Retains closed concrete element types for heterogeneous lists widened to `List Dynamic` (e.g. `&list:concat`).
  list_element_types: Option<Vec<Arc<CalcitTypeAnnotation>>>,
  /// Nominal constructors and their payload layouts across the elements of a list.
  element_constructor: Option<ListConstructors>,
  /// Slot contracts for a known anonymous enum constructor, including its head.
  enum_slots: Option<EnumConstructorShape>,
  /// Retains concrete scalar or Option payload origin across local `assert-type` widening.
  scalar_origin: Option<Arc<CalcitTypeAnnotation>>,
  /// Retains a known non-inline callable target carried through a local or parameter.
  known_function: Option<CalcitImport>,
  /// The value's actual construction/transport proves its attached impl table.
  /// A declared nominal data contract alone does not establish this identity.
  exact_impls: bool,
  /// Runtime list header comes from a checked builder (e.g. `&buf-list:to-list`)
  /// that maintains non-colliding `PureScalar`/`ExactHeapPtr`/`STRICT_BOXED` invariants.
  strict_safe_list_header: bool,
}

impl PartialEq for WasmTypeEvidence {
  fn eq(&self, other: &Self) -> bool {
    self.annotation == other.annotation && self.exact_impls == other.exact_impls
  }
}

impl WasmTypeEvidence {
  fn has_nominal_enum_type(&self) -> bool {
    let ty = expand_wasm_value_type(&self.annotation);
    match ty.as_ref() {
      CalcitTypeAnnotation::Enum(..) | CalcitTypeAnnotation::EnumValue(_) => true,
      CalcitTypeAnnotation::TypeRef(..) => ty.resolve_to_enum().is_some(),
      _ => false,
    }
  }

  fn joined_enum_slots(&self, other: &Self) -> Option<EnumConstructorShape> {
    let left = self.enum_slots.as_ref()?;
    let right = other.enum_slots.as_ref()?;
    if self.annotation != other.annotation {
      return None;
    }
    if left == right {
      Some(left.clone())
    } else if self.has_nominal_enum_type() {
      left.merge_tagged(right)
    } else {
      None
    }
  }

  fn known_list_element(&self) -> Option<Self> {
    let ListConstructors::EnumElements(entry) = self.element_constructor.as_ref()? else {
      return None;
    };
    let (annotation, shape) = entry.as_ref();
    Some(Self {
      enum_slots: Some(shape.clone()),
      ..Self::contract(annotation.clone())
    })
  }

  fn homogeneous_enum_payload(&self) -> Option<Arc<CalcitTypeAnnotation>> {
    let (_, payloads) = self.enum_slots.as_ref()?.fixed_slots()?.split_first()?;
    let Some(first) = payloads.first() else {
      return Some(calcit_core::calcit::type_annotation::NEVER_TYPE.clone());
    };
    let kind = ContainerSlotKind::from_type_annotation(&first.ty);
    (matches!(kind, ContainerSlotKind::PureScalar | ContainerSlotKind::ExactHeapPtr)
      && !first.ty.contains_type_var()
      && payloads.iter().all(|item| item.ty == first.ty))
    .then(|| first.ty.clone())
  }

  fn projected_enum_list(&self) -> Option<(Arc<CalcitTypeAnnotation>, ContainerSlotKind)> {
    if let Some(element) = self.homogeneous_enum_payload() {
      let kind = ContainerSlotKind::from_type_annotation(&element);
      return Some((Arc::new(CalcitTypeAnnotation::List(element)), kind));
    }
    let (_, fields) = self.enum_slots.as_ref()?.fixed_slots()?.split_first()?;
    let mut kind = ContainerSlotKind::EmptyUntyped;
    for field in fields {
      let next = ContainerSlotKind::from_type_annotation(&field.ty);
      if field.ty.contains_type_var() || !matches!(next, ContainerSlotKind::PureScalar | ContainerSlotKind::ExactHeapPtr) {
        return None;
      }
      kind = kind.join(next);
    }
    (kind == ContainerSlotKind::DynamicBoxed).then(|| {
      (
        Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(fields.iter().map(|s| s.ty.clone()).collect()))),
        kind,
      )
    })
  }

  fn contract(annotation: Arc<CalcitTypeAnnotation>) -> Self {
    Self {
      annotation,
      literal_fields: None,
      codec_hint: None,
      set_member_types: None,
      list_element_types: None,
      element_constructor: None,
      enum_slots: None,
      scalar_origin: None,
      known_function: None,
      storage: OpenStorage::Unspecified,
      exact_impls: false,
      strict_safe_list_header: false,
    }
  }
}

#[derive(Clone, Default)]
struct InlineClosure {
  /// Parameter names in declaration order, without `?` / `&` markers.
  params: Vec<String>,
  /// Leading parameters that need an argument. The parameters after them,
  /// except a trailing rest parameter, are `?` optional.
  required: usize,
  /// The last parameter is a `&` rest parameter.
  rest: bool,
  /// Fixed-arity trailing Option parameters bind omission to nominal None.
  option_types: Vec<Arc<CalcitTypeAnnotation>>,
  arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  return_type: Option<Arc<CalcitTypeAnnotation>>,
  body: Vec<Calcit>,
  captured_locals: HashMap<String, u32>,
  captured_local_types: HashMap<String, WasmTypeEvidence>,
  captured_closures: HashMap<String, Arc<InlineClosure>>,
  self_name: Option<String>,
  materialized_local: Option<u32>,
  captured_self_closure: Option<Arc<(String, u32, closure::ClosureParamShape)>>,
}

impl InlineClosure {
  /// Parameters bound one-to-one to arguments: required and `?` optional ones.
  fn positional(&self) -> usize {
    self.params.len() - usize::from(self.rest)
  }

  /// Whether a call with `count` arguments binds without an arity error.
  fn accepts(&self, count: usize) -> bool {
    count >= self.required && (self.rest || count <= self.positional())
  }

  fn describe_arity(&self) -> String {
    let positional = self.positional();
    if self.rest {
      format!("at least {}", self.required)
    } else if self.required == positional {
      positional.to_string()
    } else {
      format!("{} to {positional}", self.required)
    }
  }
}

#[derive(Clone)]
struct StaticFnDef {
  recursive_name: Option<String>,
  params: Vec<String>,
  body: Vec<Calcit>,
  arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  callback_arities: HashMap<usize, usize>,
  fixed_arity: bool,
  rest_arity: Option<usize>,
  nil_sensitive: bool,
  trait_sensitive: bool,
  method_sensitive: bool,
  open_dynamic_cycle: bool,
}

type FunctionValueDependencies = Rc<RefCell<HashMap<u32, HashSet<u32>>>>;

enum InlineArgument {
  Value(u32),
  Closure(Arc<InlineClosure>, Option<u32>),
}

/// Context for WASM code generation within a single function.
struct WasmGenCtx {
  source_fn_index: Option<u32>,
  enclosing_instance: Option<u32>,
  instances: Rc<RefCell<specialization::Instances>>,
  function_value_dependencies: FunctionValueDependencies,
  /// Namespace of the definition currently being emitted.
  source_ns: String,
  /// Map from local variable name to WASM local index
  locals: HashMap<String, u32>,
  /// Call-site-specialized source types for locals. Values keep the existing
  /// f64 ABI; this map only guides lowering that needs nominal type evidence.
  local_types: HashMap<String, WasmTypeEvidence>,
  /// Immutable let values with exact definition targets. Fresh WASM local
  /// indices preserve lexical identity across shadowing and captured scopes.
  local_function_values: HashMap<u32, CalcitImport>,
  /// Immutable let values bound to a compile-time Number literal. Fresh WASM
  /// local indices preserve lexical identity across shadowing and captured scopes.
  local_number_literals: HashMap<u32, f64>,
  /// Local declarations to add (beyond parameters)
  extra_locals: Vec<ValType>,
  /// Next local index (starts after parameters)
  next_local: u32,
  /// Whether this function uses recur (needs loop wrapping)
  uses_recur: bool,
  /// Argument local indices in order (for recur)
  arg_indices: Vec<u32>,
  /// `(required, rest)` parameter shape behind `arg_indices` when it has `?` /
  /// `&` parameters; a plain `recur` binds its arguments by the same rules as
  /// a call. `None` means every parameter is required.
  recur_shape: Option<(usize, bool)>,
  /// A specialized loop must preserve these actual argument contracts on every
  /// back edge; declared nominal shapes alone cannot preserve attached impls.
  recur_evidence: Option<Vec<WasmTypeEvidence>>,
  /// Collected instructions
  instructions: Vec<Instruction<'static>>,
  /// Function name → index map for cross-function calls
  fn_index: HashMap<String, u32>,
  /// Function name → WASM arity (number of f64 params, excluding markers)
  fn_arity: HashMap<String, u32>,
  /// Function name → fixed-arity (params before `&`) for functions with rest args.
  /// WASM arity for these is `fixed_arity + 1` (the rest list pointer).
  fn_has_rest: HashMap<String, u32>,
  /// Internal native signatures keyed by WASM function index.
  fn_signatures: HashMap<u32, InternalFnSig>,
  /// Native value representation for WASM locals that do not use the f64 slot ABI.
  local_reprs: HashMap<u32, NativeValRepr>,
  /// F64 locals guaranteed to hold an unboxed scalar (e.g. immutable specialized params).
  unboxed_scalar_locals: HashSet<u32>,
  /// Whether the module may contain heap-boxed JSON scalars.
  has_boxed_json_scalars: bool,
  /// Internal runtime helper name → function index.
  runtime_fn_index: HashMap<String, u32>,
  /// Tag name → integer ID map (compile-time constant, shared across all functions)
  tag_index: HashMap<String, u32>,
  /// Stable definition identities, display names, and field layouts.
  struct_layouts: StructLayouts,
  /// Compact nominal Enum variant descriptors (`layout_id >= 1`).
  enum_layouts: EnumLayouts,
  /// Whole-program canonical `TypeId` table (`1..=N`, `0` = never-boxed).
  any_type_table: any_box::AnyTypeTable,
  /// Current block nesting depth relative to the recur loop
  /// (0 = directly inside the loop, 1 = inside one if/block, etc.)
  block_depth: u32,
  /// qualified atom names whose unsupported initializers have been overwritten by a dominating `reset!`.
  reset_initialized_atoms: HashSet<String>,
  /// String literal pool: string content → logical pointer (f64).
  /// Strings are pre-allocated in a data segment before the heap.
  string_pool: HashMap<String, u32>,
  /// Qualified atom name → mutable global slot and static first-class Ref handle.
  atom_globals: HashMap<String, static_data::GlobalRef>,
  /// qualified atom name ("ns/def") → whether its Ref inner type is a proven scalar
  atom_is_scalar: HashMap<String, bool>,
  /// qualified value name ("ns/def") → preprocessed expression for inlining.
  value_imports: HashMap<String, Calcit>,
  /// Statically resolved function definitions available for closure-argument specialization.
  static_fn_defs: HashMap<String, Arc<StaticFnDef>>,
  /// Registry for object-safe `(Dyn Trait)` fat pointers and `BrTable` dispatch trampolines.
  dyn_traits: Rc<RefCell<dyn_trait::DynTraitRegistry>>,
  /// Registry for static closure singletons, lifted closure bodies, and `__closure_call_<arity>` trampolines.
  closures: Rc<RefCell<closure::ClosureRegistry>>,
  /// Self-binding for the lifted recursive closure currently being compiled: `(name, body_fn_idx, shape)`.
  self_closure: Option<(String, u32, closure::ClosureParamShape)>,
  /// Resolved positional parameter type contracts for `self_closure`.
  self_closure_arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  /// Target-approved host imports keyed by `(module, field)`.
  host_imports: HashMap<(String, String), u32>,
  /// Selected output ABI. Surface Calcit calls stay target-independent.
  target: WasmTarget,
  boundary: WasmBoundary,
  world: WasiWorld,
  wasi_http_stream: Option<http_proxy::WasiHttpStreamContext>,
  /// Statically known closures retain the lexical local bindings visible at creation.
  /// They are specialized at known call sites instead of receiving a dynamic heap ABI.
  lambda_locals: HashMap<String, Arc<InlineClosure>>,
  /// Active static specializations, used to reject recursive inlining deterministically.
  specialization_stack: Vec<String>,
  /// Value locals whose attached impls are one of a finite set of actual
  /// identities, chosen at runtime by an i32 selector local.
  impl_selectors: HashMap<u32, ImplSelector>,
  /// Per loop parameter: the impl alternatives carried across back edges.
  recur_selectors: Vec<Option<ImplSelector>>,
  /// Back-edge identities missing from the current loop's alternatives.
  recur_missing: Vec<(usize, WasmTypeEvidence)>,
  /// Initial scalar and enum-slot evidence invalidated on a specialized back edge.
  recur_lost_evidence: Vec<RecurEvidenceLoss>,
  /// True while compiling a loop body inside `emit_selected_recur_loop`.
  in_selected_recur_loop: bool,
  /// Tracks expanded `DataShapeGraph` node visits during a single map codec emission.
  map_codec_expanded_nodes: usize,
}

/// An i32 local selecting one entry of `alternatives` for a value local.
/// Each alternative is exact evidence of a nominal value's attached impls.
#[derive(Clone)]
struct ImplSelector {
  local: u32,
  alternatives: Vec<WasmTypeEvidence>,
}

impl ImplSelector {
  fn index_of(&self, evidence: &WasmTypeEvidence) -> Option<usize> {
    self.alternatives.iter().position(|alternative| alternative == evidence)
  }
}

/// Internal marker, never surfaced: the loop is retried with wider
/// alternatives once a back edge reveals another impl.
const RECUR_IMPL_RETRY: &str = "RETRY_RECUR_IMPL_SELECTION";
/// Internal marker, never surfaced: the loop is retried with scalar origin cleared
/// once a back edge changes the runtime origin of an open loop parameter.
struct RecurEvidenceLoss {
  literal_fields: bool,
  element_constructor: bool,
  index: usize,
  nominal_enum: bool,
  scalar_origin: bool,
  enum_slots: bool,
  dynamic_boxed: bool,
}

const RECUR_EVIDENCE_RETRY: &str = "RETRY_RECUR_EVIDENCE";
/// Ends the error for a loop parameter past `MAX_IMPL_ALTERNATIVES`.
const IMPL_LIMIT: &str = "implementation identities";
/// Bound the code duplicated per dispatch on a selected value.
const MAX_IMPL_ALTERNATIVES: usize = 8;

impl WasmGenCtx {
  fn record_function_value(&mut self, qualified: &str) {
    if let Some(&target) = self.fn_index.get(qualified) {
      self.record_function_value_idx(target);
    }
  }

  fn record_function_value_idx(&mut self, target: u32) {
    if let Some(source) = self.source_fn_index {
      self
        .function_value_dependencies
        .borrow_mut()
        .entry(source)
        .or_default()
        .insert(target);
    }
  }

  fn new(num_params: u32, env: WasmCompileEnv) -> Self {
    WasmGenCtx {
      source_fn_index: None,
      enclosing_instance: None,
      instances: env.instances,
      function_value_dependencies: env.function_value_dependencies,
      source_ns: calcit_core::calcit::CORE_NS.to_owned(),
      locals: HashMap::new(),
      local_types: HashMap::new(),
      local_function_values: HashMap::new(),
      local_number_literals: HashMap::new(),
      extra_locals: Vec::new(),
      next_local: num_params,
      uses_recur: false,
      arg_indices: Vec::new(),
      recur_shape: None,
      recur_evidence: None,
      instructions: Vec::new(),
      fn_index: env.fn_index,
      fn_arity: env.fn_arity,
      fn_has_rest: env.fn_has_rest,
      fn_signatures: env.fn_signatures,
      local_reprs: HashMap::new(),
      unboxed_scalar_locals: HashSet::new(),
      has_boxed_json_scalars: env.has_boxed_json_scalars,
      runtime_fn_index: env.runtime_fn_index,
      tag_index: env.tag_index,
      struct_layouts: env.struct_layouts,
      enum_layouts: env.enum_layouts,
      any_type_table: env.any_type_table,
      block_depth: 0,
      string_pool: env.string_pool,
      atom_globals: env.atom_globals,
      atom_is_scalar: env.atom_is_scalar,
      reset_initialized_atoms: HashSet::new(),
      value_imports: env.value_imports,
      static_fn_defs: env.static_fn_defs,
      dyn_traits: env.dyn_traits,
      closures: env.closures,
      self_closure: None,
      self_closure_arg_types: Vec::new(),
      host_imports: env.host_imports,
      target: env.target,
      boundary: env.boundary,
      world: env.world,
      wasi_http_stream: env.wasi_http_stream,
      lambda_locals: HashMap::new(),
      specialization_stack: vec![],
      impl_selectors: HashMap::new(),
      recur_selectors: vec![],
      recur_missing: vec![],
      recur_lost_evidence: vec![],
      in_selected_recur_loop: false,
      map_codec_expanded_nodes: 0,
    }
  }

  /// Allocate an anonymous f64 local variable.
  fn alloc_local(&mut self) -> u32 {
    self.alloc_local_typed(ValType::F64)
  }

  /// Allocate an anonymous local variable of the given type.
  fn alloc_local_typed(&mut self, vt: ValType) -> u32 {
    let idx = self.next_local;
    self.next_local += 1;
    self.extra_locals.push(vt);
    idx
  }

  fn declare_local(&mut self, name: &str) -> u32 {
    self.declare_local_with_repr(name, NativeValRepr::F64)
  }

  fn local_repr(&self, index: u32) -> NativeValRepr {
    self.local_reprs.get(&index).copied().unwrap_or(NativeValRepr::F64)
  }

  fn declare_local_with_repr(&mut self, name: &str, repr: NativeValRepr) -> u32 {
    let idx = self.alloc_local_typed(repr.val_type());
    self.locals.insert(name.to_owned(), idx);
    if repr != NativeValRepr::F64 {
      self.local_reprs.insert(idx, repr);
    }
    idx
  }

  fn emit_local_as_f64(&mut self, index: u32) {
    self.emit_local_as_repr(index, NativeValRepr::F64);
  }

  fn emit_local_as_repr(&mut self, index: u32, dst: NativeValRepr) {
    let src = self.local_repr(index);
    self.emit(Instruction::LocalGet(index));
    emit_convert_repr(self, src, dst);
  }

  fn emit(&mut self, instr: Instruction<'static>) {
    self.instructions.push(instr);
  }

  /// Emit a `Call` to a runtime helper by name.
  /// Caller must push the arguments onto the stack first.
  /// Panics if the name is not registered.
  pub(super) fn call_rt(&mut self, name: &str) {
    let fn_idx = *self
      .runtime_fn_index
      .get(name)
      .unwrap_or_else(|| panic!("runtime helper missing: {name}"));
    self.emit(Instruction::Call(fn_idx));
  }

  // -----------------------------------------------------------------------
  // Integer arithmetic helpers
  // -----------------------------------------------------------------------

  /// `local += 1` — 4-instruction pattern compressed to one call.
  pub(super) fn i32_inc(&mut self, local: u32) {
    self.emit(Instruction::LocalGet(local));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(local));
  }

  /// `local -= 1`.
  pub(super) fn i32_dec(&mut self, local: u32) {
    self.emit(Instruction::LocalGet(local));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(local));
  }

  /// `local = a + b` — store sum of two i32 locals into `dst`.
  #[allow(dead_code)]
  pub(super) fn i32_add_into(&mut self, a: u32, b: u32, dst: u32) {
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(dst));
  }

  /// `local = a - b`.
  #[allow(dead_code)]
  pub(super) fn i32_sub_into(&mut self, a: u32, b: u32, dst: u32) {
    self.emit(Instruction::LocalGet(a));
    self.emit(Instruction::LocalGet(b));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(dst));
  }

  // -----------------------------------------------------------------------
  // Control-flow structure helpers (Block / Loop / If)
  // -----------------------------------------------------------------------

  /// Begin a `block` (used as the outer breakable container around a loop).
  pub(super) fn begin_block(&mut self) {
    self.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
  }

  /// Begin a `loop` (the inner repeated body).
  pub(super) fn begin_loop(&mut self) {
    self.emit(Instruction::Loop(wasm_encoder::BlockType::Empty));
  }

  /// Begin an `if` with no result value (void block).
  pub(super) fn begin_block_if(&mut self) {
    self.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  }

  /// Emit `end` for a single block/loop/if.
  #[allow(dead_code)]
  pub(super) fn end_one(&mut self) {
    self.emit(Instruction::End);
  }

  /// Emit two `end`s — closes a loop then its surrounding block.
  pub(super) fn end_block_loop(&mut self) {
    self.emit(Instruction::End); // end loop
    self.emit(Instruction::End); // end block
  }

  /// `br 0` — jump back to the top of the enclosing loop.
  pub(super) fn br_loop(&mut self) {
    self.emit(Instruction::Br(0));
  }

  /// `br_if 1` — exit the outer block (break out of the block+loop pair) if i32 on stack is non-zero.
  pub(super) fn br_if_exit(&mut self) {
    self.emit(Instruction::BrIf(1));
  }

  /// Emit the "i >= count → break" guard common to all forward-indexed loops.
  /// Expects both locals to be i32. Emits: `LocalGet(i); LocalGet(count); I32GeU; BrIf(1)`.
  pub(super) fn loop_exit_if_ge(&mut self, i: u32, count: u32) {
    self.emit(Instruction::LocalGet(i));
    self.emit(Instruction::LocalGet(count));
    self.emit(Instruction::I32GeU);
    self.br_if_exit();
  }

  /// Emit the "i < 0 → break" guard used by reverse loops.
  /// Expects `i` to be an i32. Emits: `LocalGet(i); I32Const(0); I32LtS; BrIf(1)`.
  pub(super) fn loop_exit_if_neg(&mut self, i: u32) {
    self.emit(Instruction::LocalGet(i));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32LtS);
    self.br_if_exit();
  }

  /// Push an i32 local onto the WASM stack as f64.
  /// Common return pattern: `LocalGet(ptr) + F64ConvertI32U`.
  pub(super) fn ptr_to_f64(&mut self, local: u32) {
    self.emit(Instruction::LocalGet(local));
    self.emit(Instruction::F64ConvertI32U);
  }

  /// Allocate a new i32 local and initialise it to a constant.
  /// Common pattern: `let x = alloc_local_typed(I32); I32Const(val); LocalSet(x)`.
  pub(super) fn alloc_i32(&mut self, val: i32) -> u32 {
    let local = self.alloc_local_typed(ValType::I32);
    self.emit(Instruction::I32Const(val));
    self.emit(Instruction::LocalSet(local));
    local
  }

  /// Allocate a new i32 local = `src + delta` (negative delta uses I32Sub).
  /// Replaces: `alloc_local_typed(I32) + LocalGet(src) + I32Const(|delta|) + I32Add/Sub + LocalSet`.
  pub(super) fn i32_offset(&mut self, src: u32, delta: i32) -> u32 {
    let local = self.alloc_local_typed(ValType::I32);
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Const(delta.unsigned_abs() as i32));
    if delta >= 0 {
      self.emit(Instruction::I32Add);
    } else {
      self.emit(Instruction::I32Sub);
    }
    self.emit(Instruction::LocalSet(local));
    local
  }
}

/// Check that `args` has exactly `n` elements and return an error if not.
#[inline]
fn expect_arity(n: usize, args: &[Calcit], proc_name: &str) -> Result<(), String> {
  if args.len() != n {
    return Err(format!("{proc_name} expects {n} arg(s), got {}", args.len()));
  }
  Ok(())
}

/// Compute WASM arity for a function signature.
///
/// Returns `(wasm_arity, rest_fixed)`:
/// - `wasm_arity`: total number of f64 params the function takes
/// - `rest_fixed`: if the function has a rest arg, the number of fixed params
///   before `&` (`wasm_arity - 1`); otherwise `None`.
///
/// Optional marks (`?`) are transparent: callers pad nil for omitted optional args.
/// Rest args (`&`) are represented as a single f64 list-pointer param.
fn compute_fn_arity(args: &CalcitFnArgs) -> (u32, Option<u32>) {
  match args {
    CalcitFnArgs::Args(v) => (v.len() as u32, None),
    CalcitFnArgs::MarkedArgs(labels) => {
      let mut fixed: u32 = 0;
      let mut rest_param_count: u32 = 0;
      let mut rest_seen = false;
      for label in labels {
        match label {
          CalcitArgLabel::Idx(_) => {
            if rest_seen {
              rest_param_count += 1;
            } else {
              fixed += 1;
            }
          }
          CalcitArgLabel::RestMark => {
            rest_seen = true;
          }
        }
      }
      if rest_seen && rest_param_count > 0 {
        (fixed + 1, Some(fixed))
      } else {
        (fixed, None)
      }
    }
  }
}

fn fn_param_names(args: &CalcitFnArgs) -> Vec<String> {
  match args {
    CalcitFnArgs::Args(indices) => indices.iter().map(|index| CalcitLocal::read_name(*index)).collect(),
    CalcitFnArgs::MarkedArgs(labels) => labels
      .iter()
      .filter_map(|label| match label {
        CalcitArgLabel::Idx(index) => Some(CalcitLocal::read_name(*index)),
        CalcitArgLabel::RestMark => None,
      })
      .collect(),
  }
}

fn enum_contains_has_open_key(receiver: Option<&CalcitTypeAnnotation>, key: Option<&CalcitTypeAnnotation>) -> bool {
  let Some(receiver) = receiver else {
    return false;
  };
  if !matches!(
    receiver,
    CalcitTypeAnnotation::AnonymousEnum | CalcitTypeAnnotation::EnumValue(_) | CalcitTypeAnnotation::Enum(_, _)
  ) && receiver.resolve_to_enum().is_none()
  {
    return false;
  }
  key.is_none_or(|annotation| {
    !annotation.is_proven_for(&CalcitTypeAnnotation::Number)
      && (nil_type_evidence_is_open(annotation)
        || matches!(
          annotation,
          CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::TypeRef(_, _)
        ))
  })
}

fn direct_scalar_type_test(expr: &Calcit) -> bool {
  let any_open_operand = |items: &calcit_core::calcit::CalcitList| {
    items.iter().skip(1).any(|operand| {
      infer_static_type_from_expr(operand).is_none_or(|annotation| wasm_type_requires_scalar_specialization(&annotation))
    })
  };
  match expr {
    Calcit::Proc(CalcitProc::NilQuestion) => true,
    Calcit::List(items)
      if matches!(
        items.first(),
        Some(Calcit::Proc(
          CalcitProc::NumberQuestion | CalcitProc::TagQuestion | CalcitProc::BoolQuestion | CalcitProc::TypeOf
        ))
      ) =>
    {
      let proven_scalar = items
        .get(1)
        .and_then(infer_static_type_from_expr)
        .is_some_and(|annotation| annotation.is_proven_for(&CalcitTypeAnnotation::Number) || proven_scalar_kind(&annotation).is_some());
      // Do not revisit the proc head as a bare predicate value. Its proven
      // operand needs no specialization of unrelated generic parameters.
      !proven_scalar || items.iter().skip(1).any(direct_scalar_type_test)
    }
    Calcit::List(items) => {
      let direct = match items.first() {
        Some(Calcit::Proc(CalcitProc::NilQuestion | CalcitProc::NativeEnumParams)) => true,
        Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)) => {
          if let (Some(def), Some(Calcit::Tag(tag))) = (items.get(1).and_then(|def| resolve_enum_ref(def).ok()), items.get(2))
            && let Some(variant) = def.find_variant(tag)
          {
            variant.payload_types().iter().zip(items.iter().skip(3)).any(|(field, value)| {
              matches!(field.as_ref(), CalcitTypeAnnotation::Dynamic)
                && infer_static_type_from_expr(value).is_none_or(|ty| wasm_type_requires_scalar_specialization(&ty))
            })
          } else {
            false
          }
        }
        Some(Calcit::Proc(CalcitProc::NativeLessThan | CalcitProc::NativeGreaterThan)) => items.iter().skip(1).any(|operand| {
          infer_static_type_from_expr(operand).is_none_or(|annotation| !annotation.is_proven_for(&CalcitTypeAnnotation::Number))
        }),
        Some(Calcit::Proc(
          CalcitProc::NativeEquals
          | CalcitProc::Identical
          | CalcitProc::Set
          | CalcitProc::NativeInclude
          | CalcitProc::NativeExclude
          | CalcitProc::NativeSetIncludes
          | CalcitProc::NativeUnion
          | CalcitProc::NativeDifference
          | CalcitProc::NativeSetIntersection
          | CalcitProc::NativeListToSet
          | CalcitProc::NativeMap
          | CalcitProc::NativeMapGet
          | CalcitProc::NativeMapContains
          | CalcitProc::NativeMapAssoc
          | CalcitProc::NativeMapDissoc
          | CalcitProc::NativeMerge
          | CalcitProc::NativeMapDiffNew
          | CalcitProc::NativeMapDiffKeys
          | CalcitProc::NativeMapCommonKeys
          | CalcitProc::NativeMapDiffTriple
          | CalcitProc::FormatCirruEdn
          | CalcitProc::JsonStringify
          | CalcitProc::JsonPretty,
        )) => any_open_operand(items),
        // Reuse scalar specialization for open conditions instead of treating
        // the erased f64 payload as a Boolean or adding a dynamic runtime tag.
        Some(Calcit::Syntax(CalcitSyntax::If, _)) => items
          .get(1)
          .and_then(infer_static_type_from_expr)
          .is_none_or(|annotation| wasm_type_requires_scalar_specialization(&annotation)),
        Some(Calcit::Import(import)) if import.ns.as_ref() == calcit_core::calcit::CORE_NS => match import.def.as_ref() {
          "nil?" => true,
          "=" | "not=" | "union" | "difference" | "intersection" | "include" | "exclude" | "pairs-map" | "merge" | "zipmap"
          | "dissoc" => any_open_operand(items),
          _ => false,
        },
        Some(Calcit::Symbol { sym, info, .. }) if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS => match sym.as_ref() {
          "nil?" => true,
          "=" | "not=" | "union" | "difference" | "intersection" | "include" | "exclude" | "pairs-map" | "merge" | "zipmap"
          | "dissoc" => any_open_operand(items),
          _ => false,
        },
        Some(Calcit::Method(name, MethodKind::Invoke(_))) if name.as_ref() == "contains?" => enum_contains_has_open_key(
          items.get(1).and_then(infer_static_type_from_expr).as_deref(),
          items.get(2).and_then(infer_static_type_from_expr).as_deref(),
        ),
        _ => false,
      };
      direct || items.iter().any(direct_scalar_type_test)
    }
    _ => false,
  }
}

fn static_call_target(
  head: &Calcit,
  current_ns: &str,
  qualified_names: &HashSet<String>,
  unique_names: &HashMap<String, String>,
) -> Option<String> {
  match head {
    Calcit::Import(import) => Some(format!("{}/{}", import.ns, import.def)),
    Calcit::Symbol { sym, info, .. } => {
      let scoped = format!("{}/{}", info.at_ns, sym);
      if qualified_names.contains(&scoped) {
        Some(scoped)
      } else {
        let local = format!("{current_ns}/{sym}");
        qualified_names
          .contains(&local)
          .then_some(local)
          .or_else(|| unique_names.get(sym.as_ref()).cloned())
      }
    }
    Calcit::Fn { info, .. } => info
      .def_ref
      .as_ref()
      .map(|reference| format!("{}/{}", reference.def_ns, reference.def_name)),
    _ => None,
  }
}

fn static_call_graph(
  fn_defs: &[(String, String, CalcitFnArgs, Vec<Calcit>)],
  export_name_counts: &HashMap<String, usize>,
) -> HashMap<String, HashSet<String>> {
  fn visit(expr: &Calcit, ns: &str, names: &HashSet<String>, unique: &HashMap<String, String>, out: &mut HashSet<String>) {
    if let Some(target) = static_call_target(expr, ns, names, unique) {
      out.insert(target);
    }
    if let Calcit::List(items) = expr {
      for item in items.iter() {
        visit(item, ns, names, unique, out);
      }
    }
  }
  let qualified_names = fn_defs
    .iter()
    .map(|(ns, name, _, _)| format!("{ns}/{name}"))
    .collect::<HashSet<_>>();
  let unique_names = fn_defs
    .iter()
    .filter(|(_, name, _, _)| export_name_counts.get(name.as_str()).copied() == Some(1))
    .map(|(ns, name, _, _)| (name.clone(), format!("{ns}/{name}")))
    .collect::<HashMap<_, _>>();
  fn_defs
    .iter()
    .map(|(ns, name, _, body)| {
      let mut targets = HashSet::new();
      for expr in body {
        visit(expr, ns, &qualified_names, &unique_names, &mut targets);
      }
      (format!("{ns}/{name}"), targets)
    })
    .collect()
}

fn calls_itself(name: &str, calls: &HashMap<String, HashSet<String>>) -> bool {
  let mut pending: Vec<_> = calls.get(name).into_iter().flatten().collect();
  let mut seen = HashSet::new();
  while let Some(target) = pending.pop() {
    if target == name {
      return true;
    }
    if seen.insert(target) {
      pending.extend(calls.get(target).into_iter().flatten());
    }
  }
  false
}

fn reachable_call_targets<'a>(name: &str, calls: &'a HashMap<String, HashSet<String>>) -> HashSet<&'a str> {
  let mut pending: Vec<&'a str> = calls.get(name).into_iter().flatten().map(String::as_str).collect();
  let mut seen = HashSet::new();
  while let Some(target) = pending.pop() {
    if seen.insert(target) {
      pending.extend(calls.get(target).into_iter().flatten().map(String::as_str));
    }
  }
  seen
}

fn type_may_carry_open_storage(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  let expanded = expand_wasm_value_type(ty);
  matches!(
    expanded.as_ref(),
    CalcitTypeAnnotation::Dynamic
      | CalcitTypeAnnotation::TypeVar(_)
      | CalcitTypeAnnotation::TypeSlot(_)
      | CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Tuple(_)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Enum(_, _)
      | CalcitTypeAnnotation::EnumValue(_)
      | CalcitTypeAnnotation::Struct(_, _)
      | CalcitTypeAnnotation::StructValue(_)
      | CalcitTypeAnnotation::TypeRef(_, _)
  )
}

fn scc_has_open_dynamic(name: &str, calls: &HashMap<String, HashSet<String>>, open_dynamic_defs: &HashSet<String>) -> bool {
  if !calls_itself(name, calls) {
    return false;
  }
  let reachable = reachable_call_targets(name, calls);
  reachable
    .iter()
    .any(|peer| open_dynamic_defs.contains(*peer) && reachable_call_targets(peer, calls).contains(name))
}

fn collect_sensitive_defs(
  fn_defs: &[(String, String, CalcitFnArgs, Vec<Calcit>)],
  calls: &HashMap<String, HashSet<String>>,
  direct_predicate: impl Fn(&str, &str, &CalcitFnArgs, &Calcit) -> bool,
) -> HashSet<String> {
  let mut sensitive = fn_defs
    .iter()
    .filter(|(ns, name, args, body)| body.iter().any(|expr| direct_predicate(ns, name, args, expr)))
    .map(|(ns, name, _, _)| format!("{ns}/{name}"))
    .collect::<HashSet<_>>();

  loop {
    let mut changed = false;
    for (qualified, targets) in calls {
      if !sensitive.contains(qualified) && !targets.is_disjoint(&sensitive) {
        sensitive.insert(qualified.clone());
        changed = true;
      }
    }
    if !changed {
      return sensitive;
    }
  }
}

fn try_custom_def_impl(
  ns: &str,
  def_name: &str,
  export_name: &str,
  _args: &CalcitFnArgs,
  env: &WasmCompileEnv,
) -> Option<Result<CompiledFn, String>> {
  if ns != "calcit.core" {
    return None;
  }
  // Helpers for building a 2-param custom function body.
  type BodyFn = fn(&mut WasmGenCtx) -> Result<(), String>;
  let arity: u32 = 2;
  let build = |body_fn: BodyFn, en: &str, env: &WasmCompileEnv| -> Result<CompiledFn, String> {
    let mut ctx = WasmGenCtx::new(arity, env.clone());
    // Register param locals 0 and 1
    ctx.locals.insert("__p0__".into(), 0);
    ctx.locals.insert("__p1__".into(), 1);
    ctx.arg_indices.push(0);
    ctx.arg_indices.push(1);
    body_fn(&mut ctx)?;
    Ok(CompiledFn {
      export_name: Some(en.to_owned()),
      params: vec![ValType::F64; arity as usize],
      results: vec![ValType::F64],
      locals: ctx.extra_locals,
      instructions: ctx.instructions,
    })
  };
  match def_name {
    "repeat" => Some(build(
      |ctx| emit_repeat_from_locals_typed(ctx, 0, 1, ContainerSlotKind::DynamicBoxed),
      export_name,
      env,
    )),
    "interleave" => Some(build(|ctx| emit_interleave_from_locals(ctx, 0, 1), export_name, env)),
    "zipmap" => Some(build(|ctx| emit_zipmap_from_locals(ctx, 0, 1), export_name, env)),
    "intersperse" => Some(build(
      |ctx| emit_join_from_locals_typed(ctx, 0, 1, ContainerSlotKind::DynamicBoxed),
      export_name,
      env,
    )),
    "join-string" => Some(build(
      |ctx| emit_join_string_from_locals(ctx, 0, 1, calcit_core::calcit::DYNAMIC_TYPE.clone()),
      export_name,
      env,
    )),
    "try-parse-json" => Some((|| {
      let mut ctx = WasmGenCtx::new(1, env.clone());
      ctx.locals.insert("__p0__".into(), 0);
      ctx.arg_indices.push(0);
      edn_parse::emit_try_parse_json_from_local(&mut ctx, 0)?;
      Ok(CompiledFn {
        export_name: Some(export_name.to_owned()),
        params: vec![ValType::F64],
        results: vec![ValType::F64],
        locals: ctx.extra_locals,
        instructions: ctx.instructions,
      })
    })()),
    "json:parse" => Some((|| {
      let mut ctx = WasmGenCtx::new(1, env.clone());
      ctx.locals.insert("__p0__".into(), 0);
      ctx.arg_indices.push(0);
      edn_parse::emit_try_parse_json_value_from_local(&mut ctx, 0)?;
      Ok(CompiledFn {
        export_name: Some(export_name.to_owned()),
        params: vec![ValType::F64],
        results: vec![ValType::F64],
        locals: ctx.extra_locals,
        instructions: ctx.instructions,
      })
    })()),
    _ => None,
  }
}

fn program_has_boxed_json_scalars(
  fn_defs: &[(String, String, CalcitFnArgs, Vec<Calcit>)],
  value_imports: &HashMap<String, Calcit>,
) -> bool {
  fn expr_uses_json_parse(expr: &Calcit) -> bool {
    match expr {
      Calcit::Import(imp) => {
        imp.ns.as_ref() == calcit_core::calcit::CORE_NS
          && matches!(imp.def.as_ref(), "try-parse-json" | "&try-parse-json" | "json-parse")
      }
      Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), "try-parse-json" | "&try-parse-json" | "json-parse"),
      Calcit::Method(name, MethodKind::Invoke(_)) => name.as_ref() == "parse-json",
      Calcit::Proc(CalcitProc::JsonParse | CalcitProc::NativeTryParseJson | CalcitProc::NativeEnumNth) => true,
      Calcit::List(items) => {
        if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)))
          && let (Some(def), Some(Calcit::Tag(tag))) = (items.get(1), items.get(2))
          && let Ok(def) = resolve_enum_ref(def)
          && let Some(variant) = def.find_variant(tag)
          && variant
            .payload_types()
            .iter()
            .any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic))
        {
          return true;
        }
        items.iter().any(expr_uses_json_parse)
      }
      Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_json_parse),
      Calcit::Thunk(thunk) => expr_uses_json_parse(thunk.get_code()),
      Calcit::Map(map) => map.iter().any(|(k, v)| expr_uses_json_parse(k) || expr_uses_json_parse(v)),
      Calcit::Set(set) => set.iter().any(expr_uses_json_parse),
      Calcit::Recur(args) => args.iter().any(expr_uses_json_parse),
      _ => false,
    }
  }
  for (ns, def_name, _, body) in fn_defs {
    if ns == calcit_core::calcit::CORE_NS
      && matches!(
        def_name.as_str(),
        "try-parse-json" | "&try-parse-json" | "json-parse" | "parse-json" | "&core-string-methods"
      )
    {
      continue;
    }
    if body.iter().any(expr_uses_json_parse) {
      return true;
    }
  }
  for (qualified, expr) in value_imports {
    if matches!(
      qualified.as_str(),
      "calcit.core/try-parse-json"
        | "calcit.core/&try-parse-json"
        | "calcit.core/json-parse"
        | "calcit.core/&core-string-methods"
        | "calcit.core/String"
    ) {
      continue;
    }
    if expr_uses_json_parse(expr) {
      return true;
    }
  }
  false
}

fn expr_is_guaranteed_unboxed_scalar(ctx: &WasmGenCtx, expr: &Calcit) -> bool {
  if !ctx.has_boxed_json_scalars {
    return true;
  }
  match expr {
    Calcit::Bool(_) | Calcit::Number(_) | Calcit::Nil | Calcit::Unit | Calcit::Tag(_) => true,
    Calcit::Local(local) => {
      let name = local.sym.as_ref();
      ctx.locals.get(name).is_some_and(|&idx| {
        ctx.local_repr(idx) != NativeValRepr::F64
          || ctx.unboxed_scalar_locals.contains(&idx)
          || ctx.local_types.get(name).is_some_and(|ev| ev.storage == OpenStorage::RawScalar)
      })
    }
    Calcit::Symbol { sym, .. } => {
      let name = sym.as_ref();
      ctx.locals.get(name).is_some_and(|&idx| {
        ctx.local_repr(idx) != NativeValRepr::F64
          || ctx.unboxed_scalar_locals.contains(&idx)
          || ctx.local_types.get(name).is_some_and(|ev| ev.storage == OpenStorage::RawScalar)
      })
    }
    Calcit::List(items) if !items.is_empty() => match &items[0] {
      Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _)
        if items.len() == 3
          && matches!(
            CalcitTypeAnnotation::parse_type_annotation_form(&items[2]).as_ref(),
            CalcitTypeAnnotation::Dynamic
          ) =>
      {
        expr_is_guaranteed_unboxed_scalar(ctx, &items[1])
      }
      Calcit::Syntax(CalcitSyntax::AssertType, _) if items.len() == 3 => {
        let target = expand_wasm_value_type(&CalcitTypeAnnotation::parse_type_annotation_form(&items[2]));
        matches!(
          target.as_ref(),
          CalcitTypeAnnotation::Bool
            | CalcitTypeAnnotation::Nil
            | CalcitTypeAnnotation::Unit
            | CalcitTypeAnnotation::Tag
            | CalcitTypeAnnotation::Number
            | CalcitTypeAnnotation::Numeric(_)
        )
      }
      Calcit::Proc(proc) => matches!(
        proc,
        CalcitProc::NativeAdd
          | CalcitProc::NativeMinus
          | CalcitProc::NativeMultiply
          | CalcitProc::NativeDivide
          | CalcitProc::NativeNumberRem
          | CalcitProc::NativeLessThan
          | CalcitProc::NativeGreaterThan
          | CalcitProc::NativeEquals
          | CalcitProc::Identical
          | CalcitProc::Not
          | CalcitProc::NativeCompare
          | CalcitProc::BitAnd
          | CalcitProc::BitOr
          | CalcitProc::BitXor
          | CalcitProc::BitShl
          | CalcitProc::BitShr
          | CalcitProc::BitNot
          | CalcitProc::NilQuestion
          | CalcitProc::BoolQuestion
          | CalcitProc::NumberQuestion
          | CalcitProc::StringQuestion
          | CalcitProc::TagQuestion
          | CalcitProc::ListQuestion
          | CalcitProc::MapQuestion
          | CalcitProc::SetQuestion
          | CalcitProc::SymbolQuestion
          | CalcitProc::StructQuestion
          | CalcitProc::EnumQuestion
          | CalcitProc::FnQuestion
          | CalcitProc::NativeStructCount
          | CalcitProc::NativeEnumCount
          | CalcitProc::NativeStructMatches
          | CalcitProc::NativeStructContains
          | CalcitProc::NativeListEmpty
          | CalcitProc::NativeListCount
          | CalcitProc::NativeMapEmpty
          | CalcitProc::NativeMapCount
          | CalcitProc::NativeMapContains
          | CalcitProc::NativeMapIncludes
          | CalcitProc::NativeSetEmpty
          | CalcitProc::NativeSetCount
          | CalcitProc::NativeSetIncludes
      ),
      Calcit::Import(imp) => {
        let qualified = format!("{}/{}", imp.ns, imp.def);
        ctx
          .fn_index
          .get(&qualified)
          .or_else(|| ctx.fn_index.get(imp.def.as_ref()))
          .and_then(|idx| ctx.fn_signatures.get(idx))
          .is_some_and(|sig| sig.result != NativeValRepr::F64)
          || infer_static_type_from_expr(&items[0])
            .or_else(|| ctx.value_imports.get(&qualified).and_then(infer_static_type_from_expr))
            .and_then(|ty| ty.resolve_to_fn())
            .is_some_and(|sig| {
              let exp = expand_wasm_value_type(&sig.return_type);
              !exp.contains_type_var() && proven_scalar_kind(&exp).is_some()
            })
      }
      _ => false,
    },
    _ => false,
  }
}

fn emit_box_repr_to_f64(ctx: &mut WasmGenCtx, src: NativeValRepr) {
  match src {
    NativeValRepr::F64 => {}
    NativeValRepr::BoolI32 | NativeValRepr::TagI32 | NativeValRepr::UInt32 | NativeValRepr::HeapPtrI32 => {
      ctx.emit(Instruction::F64ConvertI32U);
    }
    NativeValRepr::UnitI32 => {
      ctx.emit(Instruction::Drop);
      ctx.emit(f64_const(0.0));
    }
    NativeValRepr::Int32S => ctx.emit(Instruction::F64ConvertI32S),
    NativeValRepr::Int64S => ctx.emit(Instruction::F64ConvertI64S),
    NativeValRepr::UInt64 => ctx.emit(Instruction::F64ConvertI64U),
  }
}

fn emit_unbox_f64_to_repr(ctx: &mut WasmGenCtx, dst: NativeValRepr) {
  match dst {
    NativeValRepr::F64 => {}
    NativeValRepr::BoolI32 => {
      if ctx.has_boxed_json_scalars && ctx.tag_index.contains_key("bool") {
        let tmp = ctx.alloc_local();
        ctx.emit(Instruction::LocalSet(tmp));
        emit_unbox_scalar_if_tag(ctx, tmp, "bool", false);
        ctx.emit(Instruction::LocalGet(tmp));
      }
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Ne);
    }
    NativeValRepr::TagI32 => {
      if ctx.has_boxed_json_scalars && ctx.tag_index.contains_key("tag") {
        let tmp = ctx.alloc_local();
        ctx.emit(Instruction::LocalSet(tmp));
        emit_unbox_scalar_if_tag(ctx, tmp, "tag", false);
        ctx.emit(Instruction::LocalGet(tmp));
      }
      ctx.emit(Instruction::I32TruncF64U);
    }
    NativeValRepr::UInt32 | NativeValRepr::HeapPtrI32 => {
      ctx.emit(Instruction::I32TruncF64U);
    }
    NativeValRepr::UnitI32 => {
      ctx.emit(Instruction::Drop);
      ctx.emit(Instruction::I32Const(0));
    }
    NativeValRepr::Int32S => ctx.emit(Instruction::I32TruncF64S),
    NativeValRepr::Int64S => ctx.emit(Instruction::I64TruncF64S),
    NativeValRepr::UInt64 => ctx.emit(Instruction::I64TruncF64U),
  }
}

fn emit_convert_repr(ctx: &mut WasmGenCtx, src: NativeValRepr, dst: NativeValRepr) {
  if src == dst {
    return;
  }
  match (src, dst) {
    (_, NativeValRepr::F64) => emit_box_repr_to_f64(ctx, src),
    (NativeValRepr::F64, _) => emit_unbox_f64_to_repr(ctx, dst),
    (_, NativeValRepr::UnitI32) => {
      ctx.emit(Instruction::Drop);
      ctx.emit(Instruction::I32Const(0));
    }
    (NativeValRepr::UnitI32, NativeValRepr::BoolI32)
    | (NativeValRepr::UnitI32, NativeValRepr::TagI32)
    | (NativeValRepr::UnitI32, NativeValRepr::UInt32)
    | (NativeValRepr::UnitI32, NativeValRepr::HeapPtrI32)
    | (NativeValRepr::UnitI32, NativeValRepr::Int32S) => {
      // Already i32(0) on stack
    }
    (NativeValRepr::BoolI32, NativeValRepr::UInt32 | NativeValRepr::TagI32 | NativeValRepr::Int32S)
    | (
      NativeValRepr::TagI32 | NativeValRepr::UInt32 | NativeValRepr::HeapPtrI32,
      NativeValRepr::TagI32 | NativeValRepr::UInt32 | NativeValRepr::HeapPtrI32,
    ) => {
      // Same unsigned 32-bit bit pattern
    }
    (NativeValRepr::Int32S, NativeValRepr::Int64S) => ctx.emit(Instruction::I64ExtendI32S),
    (
      NativeValRepr::BoolI32 | NativeValRepr::TagI32 | NativeValRepr::UInt32 | NativeValRepr::HeapPtrI32,
      NativeValRepr::Int64S | NativeValRepr::UInt64,
    ) => {
      ctx.emit(Instruction::I64ExtendI32U);
    }
    (NativeValRepr::TagI32 | NativeValRepr::UInt32 | NativeValRepr::HeapPtrI32, NativeValRepr::BoolI32) => {
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Ne);
    }
    _ => {
      emit_box_repr_to_f64(ctx, src);
      emit_unbox_f64_to_repr(ctx, dst);
    }
  }
}

fn compile_fn(
  source_ns: &str,
  export_name: &str,
  args: &CalcitFnArgs,
  body: &[Calcit],
  signature: Option<&CalcitFnTypeAnnotation>,
  env: &WasmCompileEnv,
) -> Result<CompiledFn, String> {
  let param_names = fn_param_names(args);

  let arity = param_names.len();
  let mut ctx = WasmGenCtx::new(arity as u32, env.clone());
  source_ns.clone_into(&mut ctx.source_ns);
  ctx.source_fn_index = env
    .fn_index
    .get(&format!("{source_ns}/{export_name}"))
    .or_else(|| env.fn_index.get(export_name))
    .copied();
  let native_sig = ctx.source_fn_index.and_then(|idx| env.fn_signatures.get(&idx)).cloned();
  let param_reprs: Vec<NativeValRepr> = native_sig
    .as_ref()
    .map_or_else(|| vec![NativeValRepr::F64; arity], |s| s.params.clone());
  let ret_repr = native_sig.as_ref().map_or(NativeValRepr::F64, |s| s.result);

  // Register parameter locals
  for (i, pname) in param_names.iter().enumerate() {
    ctx.locals.insert(pname.clone(), i as u32);
    if param_reprs[i] != NativeValRepr::F64 {
      ctx.local_reprs.insert(i as u32, param_reprs[i]);
    }
    if let Some(signature) = signature {
      let annotation = signature.arg_types.get(i).cloned().or_else(|| {
        signature
          .rest_type
          .as_ref()
          .map(|element| Arc::new(CalcitTypeAnnotation::List(element.clone())))
      });
      if let Some(annotation) = annotation {
        ctx.local_types.insert(pname.clone(), WasmTypeEvidence::contract(annotation));
      }
    }
    ctx.arg_indices.push(i as u32);
  }
  if let CalcitFnArgs::MarkedArgs(labels) = args {
    ctx.recur_shape = arg_labels_shape(labels).filter(|&(required, rest)| rest || required != arity);
  }

  reject_non_tail_recur(body, &format!("{source_ns}/{export_name}"))?;
  // Check if body uses recur
  ctx.uses_recur = body.iter().any(check_uses_recur);

  if ctx.uses_recur {
    ctx.emit(Instruction::Loop(wasm_encoder::BlockType::Result(ret_repr.val_type())));
    emit_body_as_repr(&mut ctx, body, ret_repr)?;
    ctx.emit(Instruction::End); // end loop
  } else {
    emit_body_as_repr(&mut ctx, body, ret_repr)?;
  }

  Ok(CompiledFn {
    export_name: Some(export_name.to_owned()),
    params: param_reprs.into_iter().map(NativeValRepr::val_type).collect(),
    results: vec![ret_repr.val_type()],
    locals: ctx.extra_locals,
    instructions: ctx.instructions,
  })
}

/// `recur` lowers to a branch back to the loop start, which matches its semantics only in
/// tail position; anywhere else it would silently restart the loop, so it is rejected with
/// the same tail-position rule preprocessing uses.
fn reject_non_tail_recur(body: &[Calcit], owner: &str) -> Result<(), String> {
  match calcit_core::runner::preprocess::non_tail_recur_forms(body).first() {
    Some(form) => Err(format!(
      "recur must be called directly in tail position of the function body in {owner}, got: {}",
      form.lisp_str()
    )),
    None => Ok(()),
  }
}

/// Scope a loop's argument slots and proof independently of enclosing loops.
fn emit_recur_loop(
  ctx: &mut WasmGenCtx,
  parameter_locals: Vec<u32>,
  shape: Option<(usize, bool)>,
  evidence: Option<Vec<WasmTypeEvidence>>,
  body: &[Calcit],
) -> Result<(), String> {
  let old_arg_indices = std::mem::replace(&mut ctx.arg_indices, parameter_locals);
  let old_recur_shape = std::mem::replace(&mut ctx.recur_shape, shape);
  let old_evidence = std::mem::replace(&mut ctx.recur_evidence, evidence);
  let old_block_depth = std::mem::replace(&mut ctx.block_depth, 0);
  let pre_loop_resets = ctx.reset_initialized_atoms.clone();
  ctx.emit(Instruction::Loop(wasm_encoder::BlockType::Result(ValType::F64)));
  let result = emit_body(ctx, body);
  ctx.emit(Instruction::End);
  ctx.reset_initialized_atoms = pre_loop_resets;
  ctx.block_depth = old_block_depth;
  ctx.arg_indices = old_arg_indices;
  ctx.recur_shape = old_recur_shape;
  ctx.recur_evidence = old_evidence;
  result
}

/// Check loop-carried actual evidence before retaining it for another iteration.
/// Returns the selector assignment of each argument whose loop parameter
/// carries one of several actual impl identities.
fn validate_recur_evidence(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<Vec<Option<(u32, usize)>>, String> {
  let Some(expected) = ctx.recur_evidence.clone() else {
    return Ok(vec![]);
  };
  let total = expected.len();
  let (required, rest) = ctx.recur_shape.unwrap_or((total, false));
  let positional = total - usize::from(rest);
  if args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
    || args.len() < required
    || (!rest && args.len() > positional)
  {
    return Err("E_WASM_CALL_SPECIALIZATION: specialized recur requires a fixed proven argument list".into());
  }
  let mut effective_args = Vec::with_capacity(total);
  for index in 0..positional {
    effective_args.push(args.get(index).cloned().unwrap_or(Calcit::Nil));
  }
  if rest {
    let mut packed = Vec::with_capacity(1 + args.len().saturating_sub(positional));
    packed.push(Calcit::Proc(CalcitProc::List));
    packed.extend(args[positional..].iter().cloned());
    effective_args.push(Calcit::from(packed));
  }
  let mut assignments = Vec::with_capacity(effective_args.len());
  let mut changed = None;
  let mut changed_evidence = None;
  for (index, (arg, expected)) in effective_args.iter().zip(&expected).enumerate() {
    let actual = infer_wasm_value_evidence(ctx, arg).ok_or_else(|| {
      format!(
        "E_WASM_CALL_SPECIALIZATION: recur argument {} has no loop-carried type evidence",
        index + 1
      )
    })?;
    let proven = actual.annotation.is_proven_for(&expected.annotation);
    let nominal_identity = actual.exact_impls && is_nominal_value_annotation(&actual.annotation);
    let same_scalar_origin = match &expected.scalar_origin {
      None => true,
      Some(expected_origin) => {
        let actual_origin = actual.scalar_origin.as_ref().unwrap_or(&actual.annotation);
        let exp_ty = expand_wasm_value_type(expected_origin);
        let act_ty = expand_wasm_value_type(actual_origin);
        act_ty == exp_ty || act_ty.is_proven_for(&exp_ty)
      }
    };
    let lost_enum_slots = expected.enum_slots.is_some() && expected.enum_slots != actual.enum_slots;
    let lost_element = expected.element_constructor.is_some() && expected.element_constructor != actual.element_constructor;
    let lost_fields = expected.literal_fields.is_some() && expected.literal_fields != actual.literal_fields;
    if !same_scalar_origin || lost_enum_slots || lost_element || lost_fields {
      if !ctx.in_selected_recur_loop {
        let reason = if lost_fields {
          "literal Map fields"
        } else if lost_element {
          "list element constructor"
        } else if lost_enum_slots {
          "enum field types"
        } else {
          "scalar origin"
        };
        return Err(format!(
          "E_WASM_CALL_SPECIALIZATION: recur argument {} does not preserve the loop-carried {reason}",
          index + 1
        ));
      }
      ctx.recur_lost_evidence.push(RecurEvidenceLoss {
        literal_fields: lost_fields,
        index,
        nominal_enum: false,
        scalar_origin: !same_scalar_origin,
        enum_slots: lost_enum_slots,
        element_constructor: lost_element,
        dynamic_boxed: false,
      });
      changed_evidence.get_or_insert(index);
    }
    if let Some(selector) = ctx.recur_selectors.get(index).cloned().flatten()
      && proven
      && nominal_identity
    {
      match selector.index_of(&actual) {
        Some(position) => assignments.push(Some((selector.local, position))),
        None => {
          ctx.recur_missing.push((index, actual));
          changed.get_or_insert(index);
          assignments.push(None);
        }
      }
      continue;
    }
    let both_coherent_same_nominal = is_statically_coherent_nominal(ctx, &expected.annotation)
      && is_statically_coherent_nominal(ctx, &actual.annotation)
      && nominal_type_def_ref(&expected.annotation) == nominal_type_def_ref(&actual.annotation);
    let same_impls = !expected.exact_impls
      || both_coherent_same_nominal
      || (actual.exact_impls
        && match (expected.annotation.resolve_to_enum(), actual.annotation.resolve_to_enum()) {
          (Some(expected), Some(actual)) => expected.impls == actual.impls,
          _ => match (expected.annotation.resolve_to_struct(), actual.annotation.resolve_to_struct()) {
            (Some(expected), Some(actual)) => expected.impls == actual.impls,
            _ => false,
          },
        });
    if proven && !same_impls && expected.exact_impls && nominal_identity {
      // Another actual identity reaches this back edge: retry the loop with
      // a selector over every identity instead of guessing the first one.
      ctx.recur_missing.push((index, actual));
      changed.get_or_insert(index);
      assignments.push(None);
      continue;
    }
    if !proven || !same_impls {
      if ctx.in_selected_recur_loop {
        let nominal_enum = expected.has_nominal_enum_type() && actual.annotation.is_proven_for(&CalcitTypeAnnotation::AnonymousEnum);
        ctx.recur_lost_evidence.push(RecurEvidenceLoss {
          literal_fields: false,
          index,
          nominal_enum,
          element_constructor: false,
          scalar_origin: false,
          enum_slots: false,
          dynamic_boxed: !nominal_enum,
        });
      }
      return Err(format!(
        "E_WASM_CALL_SPECIALIZATION: recur argument {} does not preserve the loop-carried type and implementation identity",
        index + 1
      ));
    }
    assignments.push(None);
  }
  if let Some(index) = changed {
    return Err(format!(
      "{RECUR_IMPL_RETRY}: recur argument {} changes the loop-carried implementation identity",
      index + 1
    ));
  }
  if let Some(index) = changed_evidence {
    return Err(format!(
      "{RECUR_EVIDENCE_RETRY}: recur argument {} changes the loop-carried type evidence",
      index + 1
    ));
  }
  Ok(assignments)
}

fn nominal_type_def_ref(ty: &CalcitTypeAnnotation) -> Option<String> {
  let expanded = expand_wasm_value_type(&Arc::new(ty.clone()));
  match expanded.as_ref() {
    CalcitTypeAnnotation::StructDef(def) => def.definition_ref.as_deref().map(str::to_owned),
    CalcitTypeAnnotation::EnumDef(def) => def.definition_ref().map(|r| r.as_ref().to_owned()),
    CalcitTypeAnnotation::Struct(def, _) | CalcitTypeAnnotation::StructValue(def) => def.definition_ref.as_deref().map(str::to_owned),
    CalcitTypeAnnotation::Enum(def, _) | CalcitTypeAnnotation::EnumValue(def) => def.definition_ref().map(|r| r.as_ref().to_owned()),
    CalcitTypeAnnotation::TypeRef(_, _) => {
      if let Some((def, path)) = expanded.resolve_to_struct_with_ref() {
        def
          .definition_ref
          .as_deref()
          .map(str::to_owned)
          .or_else(|| path.map(|(ns, def)| format!("{ns}/{def}")))
      } else if let Some((def, path)) = expanded.resolve_to_enum_with_ref() {
        def
          .definition_ref()
          .map(|r| r.as_ref().to_owned())
          .or_else(|| path.map(|(ns, def)| format!("{ns}/{def}")))
      } else {
        None
      }
    }
    _ => None,
  }
}

fn is_statically_coherent_nominal(_ctx: &WasmGenCtx, ty: &CalcitTypeAnnotation) -> bool {
  nominal_type_def_ref(ty).is_some()
}

fn has_effective_exact_impls(ctx: &WasmGenCtx, ev: &WasmTypeEvidence) -> bool {
  ev.exact_impls || is_statically_coherent_nominal(ctx, &ev.annotation)
}

fn is_nominal_value_annotation(annotation: &CalcitTypeAnnotation) -> bool {
  annotation.resolve_to_enum().is_some() || annotation.resolve_to_struct().is_some()
}

/// Emit a specialized loop, widening each parameter's actual impl identities
/// to every identity its back edges carry, selected at runtime.
fn emit_selected_recur_loop(
  ctx: &mut WasmGenCtx,
  params: &[String],
  parameter_locals: Vec<u32>,
  argument_types: Vec<WasmTypeEvidence>,
  body: &[Calcit],
  declared: &[Arc<CalcitTypeAnnotation>],
) -> Result<(), String> {
  emit_selected_recur_loop_with_shape(ctx, params, parameter_locals, argument_types, body, declared, None)
}

fn emit_selected_recur_loop_with_shape(
  ctx: &mut WasmGenCtx,
  params: &[String],
  parameter_locals: Vec<u32>,
  argument_types: Vec<WasmTypeEvidence>,
  body: &[Calcit],
  declared: &[Arc<CalcitTypeAnnotation>],
  shape: Option<(usize, bool)>,
) -> Result<(), String> {
  let initial_types = argument_types;
  let mut effective_types = initial_types.clone();
  let mut alternatives: Vec<Vec<WasmTypeEvidence>> = effective_types.iter().map(|evidence| vec![evidence.clone()]).collect();
  let mut scalar_origin_dynamic_candidates = vec![false; params.len()];
  let start = ctx.instructions.len();
  loop {
    ctx.instructions.truncate(start);
    let selectors: Vec<Option<ImplSelector>> = alternatives
      .iter()
      .zip(&effective_types)
      .map(|(identities, effective)| {
        (!is_statically_coherent_nominal(ctx, &effective.annotation) && identities.len() > 1).then(|| ImplSelector {
          local: ctx.alloc_local_typed(ValType::I32),
          alternatives: identities.clone(),
        })
      })
      .collect();
    let mut old_types = vec![];
    for (idx, ((selector, local), (param, initial))) in selectors
      .iter()
      .zip(&parameter_locals)
      .zip(params.iter().zip(&effective_types))
      .enumerate()
    {
      if initial.storage == OpenStorage::Boxed && initial_types.get(idx).is_some_and(|entry| entry.storage != OpenStorage::Boxed) {
        emit_box_local_evidence_for_open_storage(ctx, *local, &initial_types[idx])?;
      }
      if let Some(selector) = selector {
        // The argument value enters the loop as the first identity.
        ctx.emit(Instruction::I32Const(0));
        ctx.emit(Instruction::LocalSet(selector.local));
        ctx.impl_selectors.insert(*local, selector.clone());
        old_types.push((
          param.clone(),
          ctx.local_types.insert(
            param.clone(),
            WasmTypeEvidence {
              scalar_origin: initial.scalar_origin.clone(),
              ..WasmTypeEvidence::contract(initial.annotation.clone())
            },
          ),
        ));
      } else {
        old_types.push((param.clone(), ctx.local_types.insert(param.clone(), initial.clone())));
      }
    }
    let old_selectors = std::mem::replace(&mut ctx.recur_selectors, selectors.clone());
    let old_missing = std::mem::take(&mut ctx.recur_missing);
    let old_losses = std::mem::take(&mut ctx.recur_lost_evidence);
    let old_in_selected = std::mem::replace(&mut ctx.in_selected_recur_loop, true);
    let result = emit_recur_loop(ctx, parameter_locals.clone(), shape, Some(effective_types.clone()), body);
    ctx.in_selected_recur_loop = old_in_selected;
    let missing = std::mem::replace(&mut ctx.recur_missing, old_missing);
    let losses = std::mem::replace(&mut ctx.recur_lost_evidence, old_losses);
    ctx.recur_selectors = old_selectors;
    for (selector, local) in selectors.iter().zip(&parameter_locals) {
      if selector.is_some() {
        ctx.impl_selectors.remove(local);
      }
    }
    for (param, old) in old_types {
      match old {
        Some(evidence) => ctx.local_types.insert(param, evidence),
        None => ctx.local_types.remove(&param),
      };
    }
    if let Err(error) = &result
      && let Some(loss) = losses.iter().find(|loss| loss.nominal_enum)
    {
      let Some(contract) = declared
        .get(loss.index)
        .filter(|ty| matches!(expand_wasm_value_type(ty).as_ref(), CalcitTypeAnnotation::AnonymousEnum))
      else {
        return Err(error.clone());
      };
      // Recompile only the affected loop parameter at its declared AnyEnum boundary.
      effective_types[loss.index] = WasmTypeEvidence::contract(contract.clone());
      alternatives[loss.index] = vec![effective_types[loss.index].clone()];
      continue;
    }
    if let Err(error) = &result
      && let Some(loss) = losses.iter().find(|loss| loss.dynamic_boxed)
    {
      if let Some(contract) = declared.get(loss.index) {
        let expanded = expand_wasm_value_type(contract);
        if matches!(expanded.as_ref(), CalcitTypeAnnotation::Dynamic)
          && (effective_types[loss.index].storage != OpenStorage::Boxed
            || !matches!(
              expand_wasm_value_type(&effective_types[loss.index].annotation).as_ref(),
              CalcitTypeAnnotation::Dynamic
            ))
        {
          effective_types[loss.index] = WasmTypeEvidence {
            storage: OpenStorage::Boxed,
            ..WasmTypeEvidence::contract(contract.clone())
          };
          alternatives[loss.index] = vec![effective_types[loss.index].clone()];
          continue;
        }
        if matches!(expanded.as_ref(), CalcitTypeAnnotation::List(_))
          && !(matches!(
            expand_wasm_value_type(&effective_types[loss.index].annotation).as_ref(),
            CalcitTypeAnnotation::List(elem) if matches!(elem.as_ref(), CalcitTypeAnnotation::Dynamic)
          ) && effective_types[loss.index].storage == OpenStorage::Boxed)
        {
          effective_types[loss.index] = WasmTypeEvidence {
            storage: OpenStorage::Boxed,
            ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())))
          };
          alternatives[loss.index] = vec![effective_types[loss.index].clone()];
          continue;
        }
      }
      if effective_types[loss.index].storage != OpenStorage::Boxed {
        return Err(error.clone());
      }
    }
    match result {
      Err(error) if error.starts_with(RECUR_IMPL_RETRY) && !missing.is_empty() => {
        for (index, evidence) in missing {
          if !alternatives[index].contains(&evidence) {
            alternatives[index].push(evidence);
          }
          if alternatives[index].len() > MAX_IMPL_ALTERNATIVES {
            return Err(format!(
              "E_WASM_CALL_SPECIALIZATION: recur argument {} carries more than {MAX_IMPL_ALTERNATIVES} {IMPL_LIMIT}",
              index + 1
            ));
          }
        }
      }
      Err(error) if error.starts_with(RECUR_EVIDENCE_RETRY) && !losses.is_empty() => {}
      Err(error) if error.starts_with("E_WASM_NIL_TYPE_EVIDENCE:") => {
        if let Some(index) = (0..params.len()).find(|&idx| {
          scalar_origin_dynamic_candidates[idx]
            && effective_types[idx].storage != OpenStorage::Boxed
            && declared
              .get(idx)
              .is_some_and(|ty| matches!(expand_wasm_value_type(ty).as_ref(), CalcitTypeAnnotation::Dynamic))
        }) {
          scalar_origin_dynamic_candidates[index] = false;
          effective_types[index] = WasmTypeEvidence {
            storage: OpenStorage::Boxed,
            ..WasmTypeEvidence::contract(declared[index].clone())
          };
          alternatives[index] = vec![effective_types[index].clone()];
          continue;
        }
        return Err(error);
      }
      Err(error) if error.starts_with(RECUR_IMPL_RETRY) => {
        return Err(error.replacen(RECUR_IMPL_RETRY, "E_WASM_CALL_SPECIALIZATION", 1));
      }
      Err(error) if error.starts_with(RECUR_EVIDENCE_RETRY) => {
        return Err(error.replacen(RECUR_EVIDENCE_RETRY, "E_WASM_CALL_SPECIALIZATION", 1));
      }
      other => return other,
    }
    for loss in &losses {
      if loss.scalar_origin
        && declared
          .get(loss.index)
          .is_some_and(|ty| matches!(expand_wasm_value_type(ty).as_ref(), CalcitTypeAnnotation::Dynamic))
      {
        scalar_origin_dynamic_candidates[loss.index] = true;
      }
      for evidence in std::iter::once(&mut effective_types[loss.index]).chain(&mut alternatives[loss.index]) {
        if loss.literal_fields {
          evidence.literal_fields = None;
        }
        if loss.element_constructor {
          evidence.element_constructor = None;
        }
        if loss.scalar_origin {
          evidence.scalar_origin = None;
        }
        if loss.enum_slots {
          evidence.enum_slots = None;
        }
      }
    }
  }
}

fn check_uses_recur(expr: &Calcit) -> bool {
  match expr {
    Calcit::Proc(CalcitProc::Recur) => true,
    Calcit::List(xs) => {
      // Don't recurse into nested defn
      if let Some(Calcit::Syntax(CalcitSyntax::Defn, _)) = xs.first() {
        return false;
      }
      xs.iter().any(check_uses_recur)
    }
    _ => false,
  }
}

fn dyn_box_operand_needs_specialization(
  expr: &Calcit,
  specialized_params: Option<&HashSet<String>>,
  local_sensitivity: &HashMap<String, bool>,
) -> bool {
  match expr {
    Calcit::Number(_) | Calcit::Bool(_) | Calcit::Str(_) | Calcit::Tag(_) | Calcit::Nil | Calcit::Unit => false,
    Calcit::Import(_) | Calcit::StructDef(_) | Calcit::EnumDef(_) | Calcit::Trait(_) | Calcit::Proc(_) => false,
    Calcit::Local(local) => {
      if let Some(&sensitive) = local_sensitivity.get(local.sym.as_ref()) {
        return sensitive;
      }
      if let Some(params) = specialized_params {
        if params.contains(local.sym.as_ref()) {
          return true;
        }
        if !local.type_info.contains_type_var()
          && !nil_type_evidence_is_open(&local.type_info)
          && !is_nominal_value_annotation(&local.type_info)
        {
          return false;
        }
      }
      true
    }
    Calcit::Symbol { sym, .. } => {
      if let Some(&sensitive) = local_sensitivity.get(sym.as_ref()) {
        return sensitive;
      }
      if let Some(params) = specialized_params
        && params.contains(sym.as_ref())
      {
        return true;
      }
      true
    }
    Calcit::List(items) if !items.is_empty() => match &items[0] {
      Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
        let mut scoped = local_sensitivity.clone();
        if let Some(Calcit::List(binding)) = items.get(1) {
          let record_pair = |pair: &Calcit, scoped: &mut HashMap<String, bool>| {
            if let Calcit::List(kv) = pair
              && kv.len() == 2
              && let Some(name) = match &kv[0] {
                Calcit::Local(l) => Some(l.sym.as_ref().to_owned()),
                Calcit::Symbol { sym, .. } => Some(sym.as_ref().to_owned()),
                _ => None,
              }
            {
              let rhs_sensitive = dyn_box_operand_needs_specialization(&kv[1], specialized_params, scoped);
              scoped.insert(name, rhs_sensitive);
            }
          };
          if binding.len() == 2 && !matches!(binding[0], Calcit::List(_)) {
            record_pair(items.get(1).expect("checked"), &mut scoped);
          } else {
            for pair in binding.iter() {
              record_pair(pair, &mut scoped);
            }
          }
        }
        items
          .drop_left()
          .drop_left()
          .iter()
          .any(|item| dyn_box_operand_needs_specialization(item, specialized_params, &scoped))
      }
      Calcit::Syntax(CalcitSyntax::Quote, _) => false,
      Calcit::Syntax(CalcitSyntax::Defn, _) => true,
      Calcit::Syntax(_, _) | Calcit::Proc(_) | Calcit::Method(_, _) | Calcit::Import(_) | Calcit::StructDef(_) | Calcit::EnumDef(_) => {
        items
          .drop_left()
          .iter()
          .any(|arg| dyn_box_operand_needs_specialization(arg, specialized_params, local_sensitivity))
      }
      _ => items
        .iter()
        .any(|item| dyn_box_operand_needs_specialization(item, specialized_params, local_sensitivity)),
    },
    _ => false,
  }
}

fn expr_uses_trait_call_for_def(expr: &Calcit, arg_types: Option<&[Arc<CalcitTypeAnnotation>]>, args: Option<&CalcitFnArgs>) -> bool {
  let specialized_params = match (args, arg_types) {
    (Some(fn_args), Some(types)) => {
      let names = fn_param_names(fn_args);
      let set = names
        .into_iter()
        .zip(types.iter())
        .filter(|(_, ty)| ty.contains_type_var() || nil_type_evidence_is_open(ty) || is_nominal_value_annotation(ty))
        .map(|(name, _)| name)
        .collect::<HashSet<_>>();
      Some(set)
    }
    _ => None,
  };
  let mut scoped_sensitivity = HashMap::new();
  expr_uses_trait_call_inner(expr, specialized_params.as_ref(), &mut scoped_sensitivity)
}

fn expr_uses_trait_call_inner(
  expr: &Calcit,
  specialized_params: Option<&HashSet<String>>,
  local_sensitivity: &mut HashMap<String, bool>,
) -> bool {
  match expr {
    Calcit::List(items) => match items.first() {
      Some(Calcit::Proc(CalcitProc::NativeTraitCall)) => true,
      Some(Calcit::Syntax(CalcitSyntax::DynBox, _)) => {
        items
          .get(1)
          .is_some_and(|operand| dyn_box_operand_needs_specialization(operand, specialized_params, local_sensitivity))
          || items
            .drop_left()
            .iter()
            .any(|item| expr_uses_trait_call_inner(item, specialized_params, local_sensitivity))
      }
      Some(Calcit::Proc(CalcitProc::NativeStr | CalcitProc::TurnString | CalcitProc::NativeStrConcat)) => {
        items
          .drop_left()
          .iter()
          .any(|operand| dyn_box_operand_needs_specialization(operand, specialized_params, local_sensitivity))
          || items
            .drop_left()
            .iter()
            .any(|item| expr_uses_trait_call_inner(item, specialized_params, local_sensitivity))
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
        let mut scoped = local_sensitivity.clone();
        if let Some(Calcit::List(binding)) = items.get(1) {
          let mut visit_pair = |pair: &Calcit| -> bool {
            if let Calcit::List(kv) = pair
              && kv.len() == 2
            {
              if expr_uses_trait_call_inner(&kv[1], specialized_params, &mut scoped) {
                return true;
              }
              if let Some(name) = match &kv[0] {
                Calcit::Local(l) => Some(l.sym.as_ref().to_owned()),
                Calcit::Symbol { sym, .. } => Some(sym.as_ref().to_owned()),
                _ => None,
              } {
                let rhs_sensitive = dyn_box_operand_needs_specialization(&kv[1], specialized_params, &scoped);
                scoped.insert(name, rhs_sensitive);
              }
            }
            false
          };
          if binding.len() == 2 && !matches!(binding[0], Calcit::List(_)) {
            if visit_pair(items.get(1).expect("checked")) {
              return true;
            }
          } else {
            for pair in binding.iter() {
              if visit_pair(pair) {
                return true;
              }
            }
          }
        }
        items
          .drop_left()
          .drop_left()
          .iter()
          .any(|item| expr_uses_trait_call_inner(item, specialized_params, &mut scoped))
      }
      _ => items
        .iter()
        .any(|item| expr_uses_trait_call_inner(item, specialized_params, local_sensitivity)),
    },
    _ => false,
  }
}

fn expr_uses_method_call(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(items) => {
      matches!(items.first(), Some(Calcit::Method(_, MethodKind::Invoke(_)))) || items.iter().any(expr_uses_method_call)
    }
    _ => false,
  }
}

/// Emit instructions for a sequence of expressions (last is the return value).
fn emit_body(ctx: &mut WasmGenCtx, exprs: &[Calcit]) -> Result<(), String> {
  emit_body_as_repr(ctx, exprs, NativeValRepr::F64)
}

fn emit_unit_const_repr(ctx: &mut WasmGenCtx, dst_repr: NativeValRepr) {
  match dst_repr {
    NativeValRepr::BoolI32
    | NativeValRepr::TagI32
    | NativeValRepr::UnitI32
    | NativeValRepr::Int32S
    | NativeValRepr::UInt32
    | NativeValRepr::HeapPtrI32 => ctx.emit(Instruction::I32Const(0)),
    NativeValRepr::Int64S | NativeValRepr::UInt64 => ctx.emit(Instruction::I64Const(0)),
    NativeValRepr::F64 => ctx.emit(f64_const(0.0)),
  }
}

fn emit_body_as_repr(ctx: &mut WasmGenCtx, exprs: &[Calcit], dst_repr: NativeValRepr) -> Result<(), String> {
  // Strict preprocessing may append a function contract after the executable
  // body. `hint-fn` is compile-time metadata, not the closure's return value.
  let executable = exprs
    .iter()
    .filter(|expr| !calcit_core::builtins::syntax::is_function_metadata_hint(expr))
    .collect::<Vec<_>>();
  if executable.is_empty() {
    emit_unit_const_repr(ctx, dst_repr);
    return Ok(());
  }
  for (i, expr) in executable.iter().enumerate() {
    let is_last = i == executable.len() - 1;
    // A quoted name before the result, such as the return label in
    // `fn (x) 'Number x`, has no effect and no runtime quote value to build.
    if !is_last && is_quoted_leaf(expr) {
      continue;
    }
    if !is_last && is_inline_closure_assert_type(ctx, expr) {
      continue;
    }
    if is_last {
      emit_expr_as_repr(ctx, expr, dst_repr)?;
    } else {
      emit_expr(ctx, expr)?;
      ctx.emit(Instruction::Drop);
    }
  }
  Ok(())
}

fn is_quoted_leaf(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(items) => {
      items.len() == 2
        && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        && matches!(items.get(1), Some(Calcit::Symbol { .. }))
    }
    _ => false,
  }
}

fn is_inline_closure_assert_type(ctx: &WasmGenCtx, expr: &Calcit) -> bool {
  match expr {
    // Preprocessing lowers `assert-type <local> <type>` to `<local>`, which is
    // dropped in non-tail statement position without escaping.
    Calcit::Local(local) => ctx.lambda_locals.contains_key(local.sym.as_ref()),
    Calcit::Symbol { sym, .. } => ctx.lambda_locals.contains_key(sym.as_ref()),
    Calcit::List(items) if items.len() == 3 && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AssertType, _))) => {
      match items.get(1) {
        Some(Calcit::Local(local)) => ctx.lambda_locals.contains_key(local.sym.as_ref()),
        Some(Calcit::Symbol { sym, .. }) => ctx.lambda_locals.contains_key(sym.as_ref()),
        _ => false,
      }
    }
    _ => false,
  }
}

/// Emit an inline IIFE with TCO: `((defn name (params...) body...) init_args...)`.
///
/// - Allocates new f64 locals for each param, initializes from `init_args`.
/// - If the body uses `recur`, wraps with `loop...end` and sets up `ctx.arg_indices`
///   so that `recur` correctly jumps back to the loop start.
/// - Outer params of the same name are shadowed and restored after.
///
/// `shape` is the `(required, rest)` shape of a parameter list with `?` / `&`
/// markers; `params` then excludes the markers, and both the initial call and
/// `recur` bind arguments like native.
/// Fixed-arity trailing Option metadata supplies nominal None for omission.
fn emit_inline_iife(
  ctx: &mut WasmGenCtx,
  params: &[String],
  body: &[Calcit],
  init_args: &[Calcit],
  shape: Option<(usize, bool)>,
  option_types: &[Arc<CalcitTypeAnnotation>],
) -> Result<(), String> {
  // Evaluate all init args and store in fresh locals (before modifying ctx.locals).
  let mut param_locals: Vec<u32> = Vec::new();
  let mut param_types = init_args.iter().map(|arg| infer_wasm_value_evidence(ctx, arg)).collect::<Vec<_>>();
  if let Some((required, rest)) = shape {
    let positional = params.len() - usize::from(rest);
    if init_args.len() < required || (!rest && init_args.len() > positional) {
      return Err(format!(
        "inline function expects {} argument(s), got {}",
        if rest {
          format!("at least {required}")
        } else {
          format!("{required} to {positional}")
        },
        init_args.len()
      ));
    }
    for arg in init_args {
      let tmp = ctx.alloc_local();
      emit_expr(ctx, arg)?;
      ctx.emit(Instruction::LocalSet(tmp));
      param_locals.push(tmp);
    }
    let trailing = if param_locals.len() > positional {
      param_locals.split_off(positional)
    } else {
      vec![]
    };
    param_types.truncate(positional);
    while param_locals.len() < positional {
      let nil = ctx.alloc_local();
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::LocalSet(nil));
      param_locals.push(nil);
      // `recur` may rebind it to a non-nil value.
      param_types.push(None);
    }
    if rest {
      param_locals.push(emit_list_from_locals(ctx, &trailing));
      param_types.push(None);
    }
  } else {
    for (i, _param_name) in params.iter().enumerate() {
      let tmp = ctx.alloc_local();
      if i < init_args.len() {
        emit_expr(ctx, &init_args[i])?;
      } else if i >= params.len() - option_types.len() {
        emit_expr(ctx, &nominal_option_none_expression()?)?;
        param_types.push(infer_wasm_value_evidence(ctx, &nominal_option_none_expression()?));
      } else {
        ctx.emit(f64_const(0.0)); // nil for missing args
        param_types.push(None);
      }
      ctx.emit(Instruction::LocalSet(tmp));
      param_locals.push(tmp);
    }
  }

  // Shadow outer locals with IIFE params (save old bindings for restoration).
  let mut saved: Vec<(String, Option<u32>, Option<WasmTypeEvidence>)> = Vec::new();
  let uses_recur = body.iter().any(check_uses_recur);
  // Fixed parameters with nominal impl identities run as a selected loop, so
  // each back edge carries its actual identity to later iterations.
  let selected_types = (uses_recur && shape.is_none())
    .then(|| param_types.iter().cloned().collect::<Option<Vec<_>>>())
    .flatten()
    .filter(|types| {
      types.len() == params.len()
        && types.iter().any(|evidence| {
          (evidence.exact_impls
            && is_nominal_value_annotation(&evidence.annotation)
            && !is_statically_coherent_nominal(ctx, &evidence.annotation))
            || evidence.scalar_origin.is_some()
            || evidence.enum_slots.is_some()
            || evidence.has_nominal_enum_type()
        })
    });
  for (i, name) in params.iter().enumerate() {
    saved.push((name.clone(), ctx.locals.get(name).copied(), ctx.local_types.get(name).cloned()));
    ctx.locals.insert(name.clone(), param_locals[i]);
    if let Some(Some(annotation)) = param_types.get(i) {
      ctx.local_types.insert(name.clone(), annotation.clone());
    } else {
      ctx.local_types.remove(name);
    }
  }

  // Emit body — with a loop wrapper if TCO recur is needed.
  reject_non_tail_recur(body, "inline function")?;
  let start = ctx.instructions.len();
  let selected = match selected_types {
    Some(types) => match emit_selected_recur_loop(ctx, params, param_locals.clone(), types, body, &[]) {
      Ok(()) => true,
      // Back edges without nominal evidence keep the unselected loop, which
      // dispatches by contract as before.
      // Past the identity limit the selected loop is required, so report it.
      Err(error) if error.starts_with("E_WASM_CALL_SPECIALIZATION:") && !error.ends_with(IMPL_LIMIT) => {
        ctx.instructions.truncate(start);
        false
      }
      Err(error) => return Err(error),
    },
    None => false,
  };
  if selected {
    // Already emitted as a selected loop.
  } else if uses_recur {
    // This path does not validate the back edges, including after a selected-loop retry.
    for name in params {
      if ctx.local_types.get(name).is_some_and(WasmTypeEvidence::has_nominal_enum_type) {
        // Only the preprocessed local contract is valid after an unproven back edge.
        ctx.local_types.remove(name);
      } else if let Some(evidence) = ctx.local_types.get_mut(name) {
        evidence.element_constructor = None;
        evidence.literal_fields = None;
        evidence.exact_impls = false;
        evidence.scalar_origin = None;
        evidence.enum_slots = None;
      }
    }
    emit_recur_loop(ctx, param_locals, shape, None, body)?;
  } else {
    emit_body(ctx, body)?;
  }

  // Restore shadowed locals.
  for (name, old, old_type) in saved {
    match old {
      Some(idx) => {
        ctx.locals.insert(name.clone(), idx);
      }
      None => {
        ctx.locals.remove(&name);
      }
    }
    match old_type {
      Some(annotation) => {
        ctx.local_types.insert(name, annotation);
      }
      None => {
        ctx.local_types.remove(&name);
      }
    }
  }
  Ok(())
}

/// Loads a global `defref` slot, rejecting uninitialized closure initializers and recording any
/// static function target for reachability/specialization validation.
fn emit_atom_global_load(ctx: &mut WasmGenCtx, qualified: &str, global_idx: u32) -> Result<(), String> {
  let reset_replaced = ctx.reset_initialized_atoms.contains(qualified);
  if !reset_replaced {
    let err_opt = ctx.closures.borrow().atom_uninitialized_closures.get(qualified).cloned();
    if let Some(err) = err_opt {
      return Err(err);
    }
    let fn_target = ctx.closures.borrow().atom_initial_fn_targets.get(qualified).cloned();
    if let Some(target_fn) = fn_target {
      let short_name = target_fn.rsplit_once('/').map_or(target_fn.as_str(), |(_, n)| n);
      closure::validate_static_closure_target(ctx, &target_fn, short_name)?;
      ctx.record_function_value(&target_fn);
    }
  }
  ctx.emit(Instruction::GlobalGet(global_idx));
  Ok(())
}

fn emit_local_ref_ptr(ctx: &mut WasmGenCtx, target: &Calcit) -> Result<u32, String> {
  if !infer_wasm_static_type(ctx, target)
    .is_some_and(|ty| matches!(expand_wasm_value_type(&ty).as_ref(), CalcitTypeAnnotation::Ref(_, _)))
  {
    return Err("E_WASM_REF_TYPE_EVIDENCE: local ref access needs a proven Ref".into());
  }
  emit_ptr_to_i32(ctx, target)
}

// Local cells store the value at 0, its GC classification at 8, a persistent
// flag at 12 and a forwarding pointer at 16. Scratch allocation can reuse bytes.
fn emit_canonical_ref_ptr(instructions: &mut Vec<Instruction<'static>>, ptr: u32) {
  instructions.push(Instruction::LocalGet(ptr));
  instructions.push(Instruction::F64Load(mem_arg_f64(16)));
  instructions.push(f64_const(0.0));
  instructions.push(Instruction::F64Ne);
  instructions.push(Instruction::If(wasm_encoder::BlockType::Empty));
  instructions.push(Instruction::LocalGet(ptr));
  instructions.push(Instruction::F64Load(mem_arg_f64(16)));
  instructions.push(Instruction::I32TruncF64U);
  instructions.push(Instruction::LocalSet(ptr));
  instructions.push(Instruction::End);
}

fn ref_value_is_heap(ctx: &WasmGenCtx, expr: &Calcit) -> Result<bool, String> {
  let ty = infer_wasm_static_type(ctx, expr).ok_or("E_WASM_REF_TYPE_EVIDENCE: unknown cell payload")?;
  let ty = expand_wasm_value_type(&ty);
  match proven_disjoint_value_kind(&ty) {
    // Definition values are numeric layout/tag IDs, distinct from constructed objects.
    Some("symbol" | "struct-def" | "enum-def") => Ok(false),
    Some("fn") => Ok(true),
    Some(_) => Ok(dyn_trait::dyn_payload_is_heap(&ty)),
    None => Err(format!("E_WASM_REF_TYPE_EVIDENCE: unknown cell payload storage for {ty}")),
  }
}

fn emit_is_global_cell(ctx: &mut WasmGenCtx, ptr: u32) {
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(12)));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Eq);
}

fn emit_ref_deref(ctx: &mut WasmGenCtx, target: &Calcit) -> Result<(), String> {
  if let Some((name, global)) =
    direct_definition_reference(target).and_then(|name| ctx.atom_globals.get(&name).copied().map(|g| (name, g)))
  {
    return emit_atom_global_load(ctx, &name, global.index);
  }
  let ptr = emit_local_ref_ptr(ctx, target)?;
  emit_canonical_ref_ptr(&mut ctx.instructions, ptr);
  if !ctx.atom_globals.is_empty() {
    emit_is_global_cell(ctx, ptr);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
    ctx.call_rt("__rt_ref_global_read");
    ctx.emit(Instruction::Else);
  }
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  if !ctx.atom_globals.is_empty() {
    ctx.emit(Instruction::End);
  }
  Ok(())
}

fn emit_ref_reset(ctx: &mut WasmGenCtx, target: &Calcit, replacement: &Calcit) -> Result<(), String> {
  let ptr = emit_local_ref_ptr(ctx, target)?;
  let target_ev = infer_wasm_evidence(ctx, target);
  let target_boxes_value = matches!(
    &target_ev.storage,
    OpenStorage::Boxed | OpenStorage::ListOf(_) | OpenStorage::MapValues(_)
  );
  let is_heap = ref_value_is_heap(ctx, replacement)? || target_boxes_value;
  let value = ctx.alloc_local();
  if target_boxes_value {
    emit_storage_value(ctx, replacement, NativeValRepr::F64, &target_ev.storage)?;
  } else {
    emit_expr(ctx, replacement)?;
  }
  ctx.emit(Instruction::LocalSet(value));
  emit_canonical_ref_ptr(&mut ctx.instructions, ptr);
  if is_heap && let Some(&commit) = ctx.runtime_fn_index.get("__rt_commit_defref") {
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::I32Load(mem_arg_i32(12)));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
    ctx.emit(Instruction::LocalGet(value));
    ctx.emit(Instruction::Call(commit));
    ctx.emit(Instruction::LocalSet(value));
    ctx.emit(Instruction::End);
  }
  if !ctx.atom_globals.is_empty() {
    emit_is_global_cell(ctx, ptr);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
    ctx.emit(Instruction::LocalGet(value));
    ctx.call_rt("__rt_ref_global_write");
    ctx.emit(Instruction::Else);
  }
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(i32::from(is_heap)));
  ctx.emit(Instruction::I32Store(mem_arg_i32(8)));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  if !ctx.atom_globals.is_empty() {
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::LocalGet(value));
  Ok(())
}

/// Emit instructions for a single Calcit expression.
fn emit_expr(ctx: &mut WasmGenCtx, expr: &Calcit) -> Result<(), String> {
  match expr {
    Calcit::Number(n) => {
      ctx.emit(f64_const(*n));
    }
    Calcit::Bool(true) => {
      ctx.emit(f64_const(1.0));
    }
    Calcit::Bool(false) | Calcit::Nil | Calcit::Unit => {
      ctx.emit(f64_const(0.0));
    }
    Calcit::List(xs) if xs.is_empty() => {
      emit_list_new(ctx, &[])?;
    }
    Calcit::Tag(t) => {
      let tag_str = t.to_string();
      let id = *ctx
        .tag_index
        .get(&tag_str)
        .ok_or_else(|| format!("unknown tag in WASM codegen: {tag_str}"))?;
      ctx.emit(f64_const(id as f64));
    }
    Calcit::StructDef(s) => {
      let id = ctx.struct_layouts.id(s)?;
      ctx.emit(f64_const(id as f64));
    }
    Calcit::EnumDef(e) => {
      let key = enum_identity_tag(e);
      let id = *ctx
        .tag_index
        .get(&key)
        .ok_or_else(|| format!("unknown enum definition tag in WASM: {}", e.name()))?;
      ctx.emit(f64_const(id as f64));
    }
    Calcit::Local(local) => {
      let name = &*local.sym;
      if let Some(closure) = ctx.lambda_locals.get(name).cloned() {
        closure::emit_inline_closure_value(ctx, &closure, Some(expr))?;
      } else if let Some(&idx) = ctx.locals.get(name) {
        let narrows_scalar = ctx.local_types.get(name).is_some_and(|ev| {
          ev.storage == OpenStorage::Boxed
            && type_evidence::local_narrows_open_bound(ev, local)
            && proven_scalar_kind(&expand_wasm_value_type(&local.type_info)).is_some()
        });
        if ctx.local_types.get(name).is_some_and(|ev| ev.storage == OpenStorage::Boxed)
          && let Some(selector) = ctx.impl_selectors.get(&idx).cloned()
          && !narrows_scalar
        {
          for (position, ev) in selector.alternatives.iter().enumerate() {
            if let Some(kind) = proven_scalar_kind(&expand_wasm_value_type(&ev.annotation)) {
              ctx.emit(Instruction::LocalGet(selector.local));
              ctx.emit(Instruction::I32Const(position as i32));
              ctx.emit(Instruction::I32Eq);
              ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
              lists::box_open_scalar(ctx, idx, kind);
              ctx.emit(Instruction::Else);
            }
          }
          ctx.emit_local_as_f64(idx);
          for ev in &selector.alternatives {
            if proven_scalar_kind(&expand_wasm_value_type(&ev.annotation)).is_some() {
              ctx.emit(Instruction::End);
            }
          }
        } else {
          ctx.emit_local_as_f64(idx);
          if !ctx.impl_selectors.contains_key(&idx) && narrows_scalar {
            ctx.emit(Instruction::I32TruncF64U);
            ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
          }
        }
      } else if let Some((ref self_name, _, _)) = ctx.self_closure
        && self_name == name
      {
        ctx.emit(Instruction::LocalGet(0));
        ctx.emit(Instruction::F64ConvertI32U);
      } else {
        return Err(format!("undefined local variable: {name}"));
      }
    }
    Calcit::Symbol { sym, info, .. } => {
      let name = sym.as_ref();
      let qualified = format!("{}/{}", info.at_ns, name);
      if let Some(closure) = ctx.lambda_locals.get(name).cloned() {
        closure::emit_inline_closure_value(ctx, &closure, Some(expr))?;
      } else if let Some(&idx) = ctx.locals.get(name) {
        ctx.emit_local_as_f64(idx);
      } else if let Some((ref self_name, _, _)) = ctx.self_closure
        && self_name == name
      {
        ctx.emit(Instruction::LocalGet(0));
        ctx.emit(Instruction::F64ConvertI32U);
      } else if name == "do" && info.at_ns.as_ref() == calcit_core::calcit::CORE_NS && !ctx.fn_index.contains_key(&qualified) {
        ctx.emit(f64_const(0.0));
      } else if let Some(&global_idx) = ctx.atom_globals.get(&qualified) {
        emit_atom_global_load(ctx, &qualified, global_idx.index)?;
        ctx.emit(Instruction::Drop);
        ctx.emit(f64_const(global_idx.handle as f64));
      } else if ctx.fn_index.contains_key(&qualified) {
        closure::emit_static_closure_value(ctx, &qualified, name)?;
      } else if let Some(value_expr) = ctx.value_imports.get(&qualified).cloned() {
        emit_expr(ctx, &value_expr).map_err(|reason| format!("{reason} (symbol value `{qualified}`)"))?;
      } else if ctx.fn_index.contains_key(name) {
        closure::emit_static_closure_value(ctx, &qualified, name)?;
      } else {
        return Err(format!("unsupported WASM expression: {expr}"));
      }
    }
    Calcit::List(xs) if !xs.is_empty() => {
      emit_call_expr(ctx, xs)?;
    }
    // `do` appears as a bare (non-call) expression when used as a body sequencer in defn.
    // It's a no-op — just emit nil so it can be dropped by emit_body.
    Calcit::Import(import)
      if import.ns.as_ref() == calcit_core::calcit::CORE_NS
        && import.def.as_ref() == "do"
        && !ctx.fn_index.contains_key(&format!("{}/{}", import.ns, import.def)) =>
    {
      ctx.emit(f64_const(0.0));
    }
    Calcit::Import(import) => {
      // Check if this is a reference to a known WASM global (defref)
      let qualified = format!("{}/{}", import.ns, import.def);
      if let Some(&global_idx) = ctx.atom_globals.get(&qualified) {
        emit_atom_global_load(ctx, &qualified, global_idx.index)?;
        ctx.emit(Instruction::Drop);
        ctx.emit(f64_const(global_idx.handle as f64));
      } else if import.def.as_ref() == "{}" {
        // `{}` used as a bare expression — evaluates to an empty map.
        emit_map_new(ctx, &[])?;
      } else if import.def.as_ref() == "[]" {
        // `[]` used as a bare expression — evaluates to an empty list.
        emit_list_new(ctx, &[])?;
      } else if let Ok(struct_def) = resolve_struct_ref(expr) {
        let id = ctx.struct_layouts.id(&struct_def)?;
        ctx.emit(f64_const(id as f64));
      } else if let Ok(enum_def) = resolve_enum_ref(expr) {
        let key = enum_identity_tag(&enum_def);
        let id = *ctx
          .tag_index
          .get(&key)
          .ok_or_else(|| format!("unknown enum definition tag in WASM: {}", enum_def.name()))?;
        ctx.emit(f64_const(id as f64));
      } else if ctx.fn_index.contains_key(&qualified) {
        closure::emit_static_closure_value(ctx, &qualified, import.def.as_ref())?;
      } else if let Some(value_expr) = ctx.value_imports.get(&qualified).cloned() {
        // Imported top-level def value (e.g. a string constant). Inline its expression.
        emit_expr(ctx, &value_expr).map_err(|reason| format!("{reason} (imported value `{qualified}`)"))?;
      } else if ctx.fn_index.contains_key(import.def.as_ref()) {
        closure::emit_static_closure_value(ctx, &qualified, import.def.as_ref())?;
      } else {
        return Err(format!("E_WASM_UNSUPPORTED: unsupported value import in WASM: {qualified}"));
      }
    }
    Calcit::Str(s) => {
      let ptr = ctx
        .string_pool
        .get(s.as_ref())
        .ok_or_else(|| format!("string literal not found in pool: {s}"))?;
      ctx.emit(f64_const(*ptr as f64));
    }
    Calcit::Struct(_) => return Err("Struct literals not supported in WASM codegen (use constructor)".into()),
    Calcit::Enum(_) => return Err("Enum literals not supported in WASM codegen (use constructor)".into()),
    Calcit::Fn { info, .. } => {
      if let Some(def_ref) = &info.def_ref {
        let qualified = format!("{}/{}", def_ref.def_ns, def_ref.def_name);
        closure::emit_static_closure_value(ctx, &qualified, def_ref.def_name.as_ref())?;
      } else {
        closure::emit_fn_value(ctx, info, expr)?;
      }
    }
    // `[]` used as a bare expression (not in call position) evaluates to an empty list.
    // This arises from `cond` branches like `true []` where `[]` is the return value.
    Calcit::Proc(CalcitProc::List) => {
      emit_list_new(ctx, &[])?;
    }
    // `{}` used as a bare expression — evaluates to an empty map.
    Calcit::Proc(CalcitProc::NativeMap) => {
      emit_map_new(ctx, &[])?;
    }
    _ => return Err(format!("unsupported WASM expression: {expr}")),
  }
  Ok(())
}

fn strict_boxed_slot_desc() -> u32 {
  heap::pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, heap::ScalarKindTag::Unknown)
}

pub(super) fn type_is_boxable_closed_with_hint(ty: &Arc<CalcitTypeAnnotation>, codec_hint: Option<&Arc<CalcitTypeAnnotation>>) -> bool {
  if let Some(hint) = codec_hint
    && let CalcitTypeAnnotation::Map(sv, _) = expand_wasm_value_type(hint).as_ref()
    && let CalcitTypeAnnotation::StructValue(synth) = sv.as_ref()
  {
    return synth
      .field_types
      .iter()
      .all(|field_ty| type_is_boxable_closed_with_hint(field_ty, Some(field_ty)));
  }
  type_is_boxable_closed(ty)
}

fn union_cycle_key(union_def: &calcit_core::calcit::CalcitUnionDef) -> String {
  union_def
    .definition_ref()
    .map(|r| r.to_string())
    .unwrap_or_else(|| union_def.name.ref_str().to_owned())
}

fn union_scalar_kind(kind: &calcit_core::calcit::UnionMemberKind) -> Option<&'static str> {
  use calcit_core::calcit::UnionMemberKind;
  match kind {
    UnionMemberKind::Bool => Some("bool"),
    UnionMemberKind::Number => Some("number"),
    UnionMemberKind::Tag => Some("tag"),
    _ => None,
  }
}

pub(super) fn type_is_boxable_closed(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  let mut visited = HashSet::new();
  type_is_boxable_closed_inner(ty, &mut visited)
}

fn type_is_boxable_closed_inner(ty: &Arc<CalcitTypeAnnotation>, visited: &mut HashSet<String>) -> bool {
  let expanded = expand_wasm_value_type(ty);
  if proven_scalar_kind(&expanded).is_some() || heap::ScalarKindTag::from_type_annotation(&expanded) == heap::ScalarKindTag::NilOrTag {
    return true;
  }
  if let Some(union_def) = expanded.resolve_to_union() {
    let key = union_cycle_key(&union_def);
    if !visited.insert(key.clone()) {
      return true;
    }
    let ok = union_def.checked_members().is_ok_and(|members| {
      let mut scalar_kinds = HashSet::new();
      members.iter().all(|member| {
        if let Some(sk) = union_scalar_kind(&member.kind) {
          scalar_kinds.insert(sk);
          if scalar_kinds.len() >= 2 {
            return false;
          }
        }
        type_is_boxable_closed_inner(&member.annotation, visited)
      })
    });
    visited.remove(&key);
    return ok;
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Never => true,
    CalcitTypeAnnotation::Tuple(slots) => slots.iter().all(|slot| type_is_boxable_closed_inner(slot, visited)),
    CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => type_is_boxable_closed_inner(elem, visited),
    CalcitTypeAnnotation::Map(k, v) => type_is_boxable_closed_inner(k, visited) && type_is_boxable_closed_inner(v, visited),
    CalcitTypeAnnotation::Dynamic
    | CalcitTypeAnnotation::Any
    | CalcitTypeAnnotation::TypeVar(_)
    | CalcitTypeAnnotation::DynTrait(_)
    | CalcitTypeAnnotation::Nullable(_, _) => false,
    _ => !nil_type_evidence_is_open(&expanded) && ContainerSlotKind::from_type_annotation(&expanded) == ContainerSlotKind::ExactHeapPtr,
  }
}

pub(super) fn elem_needs_recursive_boxing(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  let mut visited = HashSet::new();
  elem_needs_recursive_boxing_inner(ty, &mut visited)
}

fn elem_needs_recursive_boxing_inner(ty: &Arc<CalcitTypeAnnotation>, visited: &mut HashSet<String>) -> bool {
  let expanded = expand_wasm_value_type(ty);
  if proven_scalar_kind(&expanded).is_some() || heap::ScalarKindTag::from_type_annotation(&expanded) == heap::ScalarKindTag::NilOrTag {
    return true;
  }
  if let Some(union_def) = expanded.resolve_to_union() {
    let key = union_cycle_key(&union_def);
    if !visited.insert(key.clone()) {
      return false;
    }
    let needs = union_def.checked_members().is_ok_and(|members| {
      members
        .iter()
        .any(|member| elem_needs_recursive_boxing_inner(&member.annotation, visited))
    });
    visited.remove(&key);
    return needs;
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Tuple(_) => true,
    CalcitTypeAnnotation::List(elem) => elem_needs_recursive_boxing_inner(elem, visited),
    CalcitTypeAnnotation::Map(_, v) => elem_needs_recursive_boxing_inner(v, visited),
    _ => false,
  }
}

fn storage_already_boxed_for_boxed_slot(storage: &OpenStorage) -> bool {
  matches!(storage, OpenStorage::Boxed)
    || matches!(storage, OpenStorage::ListOf(inner) if **inner == OpenStorage::Boxed)
    || storage.map_has_boxed_values()
}

fn expr_and_evidence_boxable_as_boxed(ctx: &WasmGenCtx, expr: &Calcit, actual: &WasmTypeEvidence) -> bool {
  if storage_already_boxed_for_boxed_slot(&actual.storage) {
    return true;
  }
  if literal_fields_are_boxable(actual.literal_fields.as_ref()) {
    return true;
  }
  if matches!(expr, Calcit::Proc(CalcitProc::List | CalcitProc::NativeMap)) {
    return true;
  }
  if let Calcit::List(items) = expr {
    if matches!(items.first(), Some(Calcit::Proc(CalcitProc::List))) {
      return items.iter().skip(1).all(|item| {
        let ev = infer_wasm_evidence(ctx, item);
        expr_and_evidence_boxable_as_boxed(ctx, item, &ev)
      });
    }
    if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeMap))) && (items.len() - 1).is_multiple_of(2) {
      return items.iter().skip(1).step_by(2).zip(items.iter().skip(2).step_by(2)).all(|(k, v)| {
        let kev = infer_wasm_evidence(ctx, k);
        let vev = infer_wasm_evidence(ctx, v);
        expr_and_evidence_boxable_as_boxed(ctx, k, &kev) && expr_and_evidence_boxable_as_boxed(ctx, v, &vev)
      });
    }
  }
  let ty = expand_wasm_value_type(actual.scalar_origin.as_ref().unwrap_or(&actual.annotation));
  type_is_boxable_closed_with_hint(&ty, actual.codec_hint.as_ref())
}

fn assert_type_target_open_storage_from_flags(
  src_storage: &OpenStorage,
  expanded_target: &CalcitTypeAnnotation,
  is_boxable_list: impl FnOnce() -> bool,
  is_boxable_map: impl FnOnce() -> bool,
) -> Option<OpenStorage> {
  if matches!(expanded_target, CalcitTypeAnnotation::Dynamic) {
    return (*src_storage != OpenStorage::Unspecified).then(|| src_storage.clone());
  }
  if let CalcitTypeAnnotation::List(elem_ty) = expanded_target
    && type_evidence::contains_open_dynamic(&expand_wasm_value_type(elem_ty))
    && (matches!(src_storage, OpenStorage::Boxed)
      || matches!(src_storage, OpenStorage::ListOf(inner) if **inner == OpenStorage::Boxed)
      || is_boxable_list())
  {
    return Some(OpenStorage::ListOf(Box::new(OpenStorage::Boxed)));
  }
  if let CalcitTypeAnnotation::Map(_, v_ty) = expanded_target
    && type_evidence::contains_open_dynamic(&expand_wasm_value_type(v_ty))
    && (src_storage.map_has_boxed_values() || *src_storage == OpenStorage::Boxed || is_boxable_map())
  {
    return Some(OpenStorage::MapValues(Box::new(OpenStorage::Boxed)));
  }
  if let CalcitTypeAnnotation::Set(elem_ty) = expanded_target
    && nil_type_evidence_is_open(&expand_wasm_value_type(elem_ty))
    && matches!(src_storage, OpenStorage::Boxed | OpenStorage::ListOf(_))
  {
    return Some(src_storage.clone());
  }
  None
}

fn assert_type_target_open_storage_for_expr(
  ctx: &WasmGenCtx,
  src_expr: &Calcit,
  src_ev: &WasmTypeEvidence,
  expanded_target: &CalcitTypeAnnotation,
) -> Option<OpenStorage> {
  assert_type_target_open_storage_from_flags(
    &src_ev.storage,
    expanded_target,
    || {
      let is_list_expr = matches!(src_expr, Calcit::Proc(CalcitProc::List))
        || matches!(src_expr, Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::List))));
      let ty = expand_wasm_value_type(src_ev.scalar_origin.as_ref().unwrap_or(&src_ev.annotation));
      if is_list_expr {
        expr_and_evidence_boxable_as_boxed(ctx, src_expr, src_ev)
      } else {
        matches!(
          ty.as_ref(),
          CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Never
        ) && type_is_boxable_closed(&ty)
      }
    },
    || {
      let is_map_expr = matches!(src_expr, Calcit::Proc(CalcitProc::NativeMap))
        || matches!(src_expr, Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeMap))));
      let ty = expand_wasm_value_type(src_ev.scalar_origin.as_ref().unwrap_or(&src_ev.annotation));
      if is_map_expr || literal_fields_are_boxable(src_ev.literal_fields.as_ref()) {
        expr_and_evidence_boxable_as_boxed(ctx, src_expr, src_ev)
      } else {
        matches!(ty.as_ref(), CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Never)
          && type_is_boxable_closed_with_hint(&ty, src_ev.codec_hint.as_ref())
      }
    },
  )
}

fn emit_upgrade_flat_map_values_strict_boxed(ctx: &mut WasmGenCtx, flat: u32) {
  // Preserve key descriptor bits (kind, strict flag, scalar tag) and set value descriptor to STRICT_BOXED.
  let key_mask =
    (heap::SLOT_KIND_MASK | heap::MAP_KEY_STRICT_BOXED_FLAG | (heap::SCALAR_TAG_MASK << heap::MAP_KEY_SCALAR_TAG_SHIFT)) as i32;
  let val_strict_bits = heap::pack_map_kv_header(0, strict_boxed_slot_desc()) as i32;
  ctx.emit(Instruction::LocalGet(flat));
  ctx.emit(Instruction::LocalGet(flat));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::I32Const(key_mask));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(val_strict_bits));
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
}

fn emit_box_map_entries(
  ctx: &mut WasmGenCtx,
  val_f64_local: u32,
  emit_entry_value: impl FnOnce(&mut WasmGenCtx, u32, u32, u32) -> Result<(), String>,
) -> Result<(), String> {
  let src_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(val_f64_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(src_ptr));
  // Preserve whether this map already holds STRICT_BOXED scalar entries so
  // nested recursive boxing never double-boxes already-boxed values.
  let was_strict_boxed = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::I32Const(heap::MAP_VAL_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalSet(was_strict_boxed));
  ctx.emit(Instruction::LocalGet(src_ptr));
  ctx.call_rt("__rt_map_linearize");
  let flat = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(flat));
  let count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(flat));
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalSet(count));
  emit_upgrade_flat_map_values_strict_boxed(ctx, flat);

  let idx = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(idx));
  ctx.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Loop(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32GeU);
  ctx.emit(Instruction::BrIf(1));

  let key_raw = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(key_raw));

  let val_raw = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(flat));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(val_raw));

  ctx.emit(Instruction::LocalGet(flat));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);

  emit_entry_value(ctx, key_raw, val_raw, was_strict_boxed)?;
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(idx));
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::LocalGet(flat));
  ctx.call_rt("__rt_map_from_flat");
  let boxed_map = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(boxed_map));
  ctx.ptr_to_f64(boxed_map);
  Ok(())
}

fn emit_box_map_by_synth_struct(
  ctx: &mut WasmGenCtx,
  val_f64_local: u32,
  synth: &Arc<calcit_core::calcit::CalcitStructDef>,
  visiting_unions: &mut HashSet<String>,
) -> Result<(), String> {
  if synth.fields.is_empty() {
    ctx.emit(Instruction::LocalGet(val_f64_local));
    return Ok(());
  }
  emit_box_map_entries(ctx, val_f64_local, |ctx, key_raw, val_raw, was_strict_boxed| {
    let mut branches = 0usize;
    for (tag, field_ty) in synth.fields.iter().zip(synth.field_types.iter()) {
      let Some(&tag_id) = ctx.tag_index.get(tag.ref_str()) else {
        continue;
      };
      ctx.emit(Instruction::LocalGet(key_raw));
      ctx.emit(f64_const(f64::from(tag_id)));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      emit_box_f64_by_type_with_hint_inner(
        ctx,
        val_raw,
        field_ty,
        &OpenStorage::Unspecified,
        Some(field_ty),
        Some(was_strict_boxed),
        visiting_unions,
      )?;
      ctx.emit(Instruction::Else);
      branches += 1;
    }
    ctx.emit(Instruction::LocalGet(val_raw));
    for _ in 0..branches {
      ctx.emit(Instruction::End);
    }
    Ok(())
  })
}

fn emit_box_map_by_literal_fields(
  ctx: &mut WasmGenCtx,
  val_f64_local: u32,
  fields: &BTreeMap<String, LiteralField>,
  visiting_unions: &mut HashSet<String>,
) -> Result<(), String> {
  if fields.is_empty() {
    ctx.emit(Instruction::LocalGet(val_f64_local));
    return Ok(());
  }
  emit_box_map_entries(ctx, val_f64_local, |ctx, key_raw, val_raw, was_strict_boxed| {
    let mut branches = 0usize;
    for (tag_name, field) in fields {
      let Some(&tag_id) = ctx.tag_index.get(tag_name.as_str()) else {
        continue;
      };
      ctx.emit(Instruction::LocalGet(key_raw));
      ctx.emit(f64_const(f64::from(tag_id)));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      if field.boxed_storage {
        ctx.emit(Instruction::LocalGet(val_raw));
      } else if let Some(sub_fields) = field
        .fields
        .as_ref()
        .filter(|fs| !fs.is_empty() && fs.values().all(LiteralField::is_boxable))
      {
        emit_box_map_by_literal_fields(ctx, val_raw, sub_fields, visiting_unions)?;
      } else {
        emit_box_f64_by_type_with_hint_inner(
          ctx,
          val_raw,
          &field.ty,
          &OpenStorage::Unspecified,
          Some(&field.ty),
          Some(was_strict_boxed),
          visiting_unions,
        )?;
      }
      ctx.emit(Instruction::Else);
      branches += 1;
    }
    ctx.emit(Instruction::LocalGet(val_raw));
    for _ in 0..branches {
      ctx.emit(Instruction::End);
    }
    Ok(())
  })
}

fn emit_box_scalar_if_not_strict_boxed(
  ctx: &mut WasmGenCtx,
  val_f64_local: u32,
  already_boxed_scalars: Option<u32>,
  emit_box: impl FnOnce(&mut WasmGenCtx),
) {
  if let Some(flag_i32) = already_boxed_scalars {
    ctx.emit(Instruction::LocalGet(flag_i32));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.emit(Instruction::LocalGet(val_f64_local));
    ctx.emit(Instruction::Else);
    emit_box(ctx);
    ctx.emit(Instruction::End);
  } else {
    emit_box(ctx);
  }
}

fn emit_box_union_heap_member_check(
  ctx: &mut WasmGenCtx,
  val_f64_local: u32,
  kind: &calcit_core::calcit::UnionMemberKind,
) -> Result<(), String> {
  use calcit_core::calcit::UnionMemberKind;
  match kind {
    UnionMemberKind::String => {
      let is_str = emit_is_string(ctx, val_f64_local)?;
      ctx.emit(Instruction::LocalGet(is_str));
      Ok(())
    }
    UnionMemberKind::List => emit_union_heap_tag_match_i32(ctx, val_f64_local, "list"),
    UnionMemberKind::Map => emit_union_heap_tag_match_i32(ctx, val_f64_local, "map"),
    UnionMemberKind::Set => emit_union_heap_tag_match_i32(ctx, val_f64_local, "set"),
    UnionMemberKind::Fn => emit_union_heap_tag_match_i32(ctx, val_f64_local, "closure"),
    UnionMemberKind::Buffer => emit_union_heap_tag_match_i32(ctx, val_f64_local, "buffer"),
    UnionMemberKind::Ref => emit_union_heap_tag_match_i32(ctx, val_f64_local, "ref"),
    UnionMemberKind::Struct(_) => emit_union_heap_tag_match_i32(ctx, val_f64_local, "struct"),
    UnionMemberKind::Enum(_) => emit_union_heap_tag_match_i32(ctx, val_f64_local, "enum"),
    other => Err(format!(
      "E_WASM_NIL_TYPE_EVIDENCE: union member `{}` cannot be boxed in WASM",
      other.describe()
    )),
  }
}

fn union_heap_tag_bucket(kind: &calcit_core::calcit::UnionMemberKind) -> &'static str {
  use calcit_core::calcit::UnionMemberKind;
  match kind {
    UnionMemberKind::String => "string",
    UnionMemberKind::List => "list",
    UnionMemberKind::Map => "map",
    UnionMemberKind::Set => "set",
    UnionMemberKind::Fn => "closure",
    UnionMemberKind::Buffer => "buffer",
    UnionMemberKind::Ref => "ref",
    UnionMemberKind::Struct(_) => "struct",
    UnionMemberKind::Enum(_) => "enum",
    _ => "other",
  }
}

fn emit_box_closed_union(
  ctx: &mut WasmGenCtx,
  val_f64_local: u32,
  union_def: &calcit_core::calcit::CalcitUnionDef,
  already_boxed_scalars: Option<u32>,
  visiting_unions: &mut HashSet<String>,
) -> Result<(), String> {
  let key = union_cycle_key(union_def);
  if !visiting_unions.insert(key.clone()) {
    return Err(format!(
      "E_WASM_NIL_TYPE_EVIDENCE: recursive union `{key}` requires recursive runtime boxing across cycles"
    ));
  }
  let res = (|| -> Result<(), String> {
    let members = union_def
      .checked_members()
      .map_err(|err| format!("E_WASM_NIL_TYPE_EVIDENCE: {err}"))?;
    let mut scalar_kinds = std::collections::BTreeSet::new();
    let mut recursive_heap_members = Vec::new();
    let mut passthrough_heap_members = Vec::new();
    let mut seen_passthrough_buckets = HashSet::new();

    for member in members {
      if let Some(sk) = union_scalar_kind(&member.kind) {
        scalar_kinds.insert(sk);
        continue;
      }
      if !type_is_boxable_closed(&member.annotation) {
        return Err(format!(
          "E_WASM_NIL_TYPE_EVIDENCE: cannot box union `{key}` member `{}` of unproven type",
          member.annotation.to_brief_string()
        ));
      }
      if elem_needs_recursive_boxing(&member.annotation) {
        recursive_heap_members.push(member);
      } else {
        let bucket = union_heap_tag_bucket(&member.kind);
        if seen_passthrough_buckets.insert(bucket) {
          passthrough_heap_members.push(member);
        }
      }
    }

    if scalar_kinds.len() >= 2 {
      let list = scalar_kinds.into_iter().collect::<Vec<_>>().join(", ");
      return Err(format!(
        "E_WASM_NIL_TYPE_EVIDENCE: cannot box union `{key}` with ambiguous unboxed scalar members ({list}) in WASM"
      ));
    }

    let mut branches = 0usize;
    for member in &recursive_heap_members {
      emit_box_union_heap_member_check(ctx, val_f64_local, &member.kind)?;
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      emit_box_f64_by_type_with_hint_inner(
        ctx,
        val_f64_local,
        &member.annotation,
        &OpenStorage::Unspecified,
        None,
        None,
        visiting_unions,
      )?;
      ctx.emit(Instruction::Else);
      branches += 1;
    }

    if let Some(&scalar_kind) = scalar_kinds.iter().next() {
      // Distinguish remaining heap members from the single scalar member before boxing it.
      for member in &passthrough_heap_members {
        emit_box_union_heap_member_check(ctx, val_f64_local, &member.kind)?;
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
        ctx.emit(Instruction::LocalGet(val_f64_local));
        ctx.emit(Instruction::Else);
        branches += 1;
      }
      if already_boxed_scalars.is_some() {
        emit_box_scalar_if_not_strict_boxed(ctx, val_f64_local, already_boxed_scalars, |ctx| {
          lists::box_open_scalar(ctx, val_f64_local, scalar_kind);
        });
      } else if matches!(scalar_kind, "bool" | "tag") && ctx.tag_index.contains_key(scalar_kind) {
        let already_boxed = equality::emit_has_heap_tag(ctx, val_f64_local, scalar_kind);
        ctx.emit(Instruction::LocalGet(already_boxed));
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
        ctx.emit(Instruction::LocalGet(val_f64_local));
        ctx.emit(Instruction::Else);
        lists::box_open_scalar(ctx, val_f64_local, scalar_kind);
        ctx.emit(Instruction::End);
      } else {
        lists::box_open_scalar(ctx, val_f64_local, scalar_kind);
      }
    } else {
      ctx.emit(Instruction::LocalGet(val_f64_local));
    }

    for _ in 0..branches {
      ctx.emit(Instruction::End);
    }
    Ok(())
  })();
  visiting_unions.remove(&key);
  res
}

fn emit_box_f64_by_type_with_hint(
  ctx: &mut WasmGenCtx,
  val_f64_local: u32,
  ty: &Arc<CalcitTypeAnnotation>,
  storage: &OpenStorage,
  codec_hint: Option<&Arc<CalcitTypeAnnotation>>,
) -> Result<(), String> {
  let mut visiting_unions = HashSet::new();
  emit_box_f64_by_type_with_hint_inner(ctx, val_f64_local, ty, storage, codec_hint, None, &mut visiting_unions)
}

fn emit_box_f64_by_type_with_hint_inner(
  ctx: &mut WasmGenCtx,
  val_f64_local: u32,
  ty: &Arc<CalcitTypeAnnotation>,
  storage: &OpenStorage,
  codec_hint: Option<&Arc<CalcitTypeAnnotation>>,
  already_boxed_scalars: Option<u32>,
  visiting_unions: &mut HashSet<String>,
) -> Result<(), String> {
  if storage_already_boxed_for_boxed_slot(storage) {
    ctx.emit(Instruction::LocalGet(val_f64_local));
    return Ok(());
  }
  if let Some(hint) = codec_hint
    && let CalcitTypeAnnotation::Map(sv, _) = expand_wasm_value_type(hint).as_ref()
    && let CalcitTypeAnnotation::StructValue(synth) = sv.as_ref()
    && synth
      .field_types
      .iter()
      .all(|field_ty| type_is_boxable_closed_with_hint(field_ty, Some(field_ty)))
  {
    return emit_box_map_by_synth_struct(ctx, val_f64_local, synth, visiting_unions);
  }
  let expanded = expand_wasm_value_type(ty);
  if let Some(kind) = proven_scalar_kind(&expanded) {
    emit_box_scalar_if_not_strict_boxed(ctx, val_f64_local, already_boxed_scalars, |ctx| {
      lists::box_open_scalar(ctx, val_f64_local, kind);
    });
    return Ok(());
  }
  if heap::ScalarKindTag::from_type_annotation(&expanded) == heap::ScalarKindTag::NilOrTag {
    emit_box_scalar_if_not_strict_boxed(ctx, val_f64_local, already_boxed_scalars, |ctx| {
      ctx.emit(Instruction::LocalGet(val_f64_local));
      ctx.emit(Instruction::I32Const(heap::ScalarKindTag::NilOrTag as i32));
      ctx.call_rt("__rt_box_scalar_by_tag");
    });
    return Ok(());
  }
  if let Some(union_def) = expanded.resolve_to_union() {
    return emit_box_closed_union(ctx, val_f64_local, &union_def, already_boxed_scalars, visiting_unions);
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Never => {
      ctx.emit(Instruction::LocalGet(val_f64_local));
      Ok(())
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      let ptr = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(val_f64_local));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalSet(ptr));
      let elem_was_strict_boxed = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
      ctx.emit(Instruction::I32Const(heap::ELEM_STRICT_BOXED_FLAG as i32));
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalSet(elem_was_strict_boxed));
      let mut boxed_locals = Vec::with_capacity(slots.len());
      for (i, slot_ty) in slots.iter().enumerate() {
        let elem_raw = ctx.alloc_local();
        ctx.emit(Instruction::LocalGet(ptr));
        ctx.emit(Instruction::F64Load(mem_arg_f64((8 + i * 8) as u64)));
        ctx.emit(Instruction::LocalSet(elem_raw));
        let boxed = ctx.alloc_local();
        let slot_storage = match storage {
          OpenStorage::List(slot_storages) => slot_storages.get(i).unwrap_or(&OpenStorage::Unspecified),
          OpenStorage::ListOf(inner) => inner.as_ref(),
          OpenStorage::Boxed => &OpenStorage::Boxed,
          _ => &OpenStorage::Unspecified,
        };
        emit_box_f64_by_type_with_hint_inner(
          ctx,
          elem_raw,
          slot_ty,
          slot_storage,
          Some(slot_ty),
          Some(elem_was_strict_boxed),
          visiting_unions,
        )?;
        ctx.emit(Instruction::LocalSet(boxed));
        boxed_locals.push(boxed);
      }
      let out = lists::emit_list_from_locals_desc(ctx, &boxed_locals, strict_boxed_slot_desc());
      ctx.emit(Instruction::LocalGet(out));
      Ok(())
    }
    CalcitTypeAnnotation::List(elem_ty) => {
      let elem_exp = expand_wasm_value_type(elem_ty);
      if !type_is_boxable_closed(&elem_exp) {
        return Err("E_WASM_NIL_TYPE_EVIDENCE: cannot box list of unproven dynamic elements".into());
      }
      if !elem_needs_recursive_boxing(&elem_exp) {
        ctx.emit(Instruction::LocalGet(val_f64_local));
        return Ok(());
      }
      let src_ptr = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(val_f64_local));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalSet(src_ptr));
      let elem_was_strict_boxed = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(src_ptr));
      ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
      ctx.emit(Instruction::I32Const(heap::ELEM_STRICT_BOXED_FLAG as i32));
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalSet(elem_was_strict_boxed));
      let count = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(src_ptr));
      ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
      ctx.emit(Instruction::LocalSet(count));
      let total_slots = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(count));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalSet(total_slots));
      let dst_ptr = emit_alloc_typed_container(ctx, count, total_slots, "list", strict_boxed_slot_desc());
      let idx = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::LocalSet(idx));
      ctx.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
      ctx.emit(Instruction::Loop(wasm_encoder::BlockType::Empty));
      ctx.emit(Instruction::LocalGet(idx));
      ctx.emit(Instruction::LocalGet(count));
      ctx.emit(Instruction::I32GeU);
      ctx.emit(Instruction::BrIf(1));
      let elem_raw = ctx.alloc_local();
      ctx.emit(Instruction::LocalGet(src_ptr));
      ctx.emit(Instruction::I32Const(8));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalGet(idx));
      ctx.emit(Instruction::I32Const(8));
      ctx.emit(Instruction::I32Mul);
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
      ctx.emit(Instruction::LocalSet(elem_raw));
      ctx.emit(Instruction::LocalGet(dst_ptr));
      ctx.emit(Instruction::I32Const(8));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalGet(idx));
      ctx.emit(Instruction::I32Const(8));
      ctx.emit(Instruction::I32Mul);
      ctx.emit(Instruction::I32Add);
      let elem_storage = match storage {
        OpenStorage::ListOf(inner) => inner.as_ref(),
        OpenStorage::Boxed => &OpenStorage::Boxed,
        _ => &OpenStorage::Unspecified,
      };
      emit_box_f64_by_type_with_hint_inner(
        ctx,
        elem_raw,
        &elem_exp,
        elem_storage,
        None,
        Some(elem_was_strict_boxed),
        visiting_unions,
      )?;
      ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
      ctx.emit(Instruction::LocalGet(idx));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalSet(idx));
      ctx.emit(Instruction::Br(0));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::End);
      ctx.ptr_to_f64(dst_ptr);
      Ok(())
    }
    CalcitTypeAnnotation::Map(k_ty, v_ty) => {
      let k_exp = expand_wasm_value_type(k_ty);
      let v_exp = expand_wasm_value_type(v_ty);
      if !type_is_boxable_closed(&k_exp) || !type_is_boxable_closed(&v_exp) {
        return Err("E_WASM_NIL_TYPE_EVIDENCE: cannot box map of unproven dynamic entries".into());
      }
      if !elem_needs_recursive_boxing(&v_exp) {
        ctx.emit(Instruction::LocalGet(val_f64_local));
        return Ok(());
      }
      let val_storage = match storage {
        OpenStorage::MapValues(inner) => inner.as_ref(),
        OpenStorage::Boxed => &OpenStorage::Boxed,
        _ => &OpenStorage::Unspecified,
      };
      emit_box_map_entries(ctx, val_f64_local, |ctx, _key_raw, val_raw, was_strict_boxed| {
        emit_box_f64_by_type_with_hint_inner(ctx, val_raw, &v_exp, val_storage, None, Some(was_strict_boxed), visiting_unions)
      })
    }
    _ if type_is_boxable_closed(&expanded) => {
      ctx.emit(Instruction::LocalGet(val_f64_local));
      Ok(())
    }
    _ => Err(format!(
      "E_WASM_NIL_TYPE_EVIDENCE: cannot box a scalar of unproven type {}",
      expanded.to_brief_string()
    )),
  }
}

fn emit_literal_or_typed_boxed(
  ctx: &mut WasmGenCtx,
  expr: &Calcit,
  actual: &WasmTypeEvidence,
  repr: NativeValRepr,
) -> Result<(), String> {
  if storage_already_boxed_for_boxed_slot(&actual.storage) {
    return emit_expr_as_repr(ctx, expr, repr);
  }
  let ty = expand_wasm_value_type(actual.scalar_origin.as_ref().unwrap_or(&actual.annotation));
  if let Some(kind) = proven_scalar_kind(&ty) {
    emit_expr_as_repr(ctx, expr, NativeValRepr::F64)?;
    let raw = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(raw));
    lists::box_open_scalar(ctx, raw, kind);
  } else if heap::ScalarKindTag::from_type_annotation(&ty) == heap::ScalarKindTag::NilOrTag {
    emit_expr_as_repr(ctx, expr, NativeValRepr::F64)?;
    ctx.emit(Instruction::I32Const(heap::ScalarKindTag::NilOrTag as i32));
    ctx.call_rt("__rt_box_scalar_by_tag");
  } else if matches!(expr, Calcit::Proc(CalcitProc::List)) {
    let empty = lists::emit_list_from_locals_desc(ctx, &[], strict_boxed_slot_desc());
    ctx.emit(Instruction::LocalGet(empty));
  } else if let Calcit::List(items) = expr
    && matches!(items.first(), Some(Calcit::Proc(CalcitProc::List)))
  {
    let mut values = Vec::with_capacity(items.len().saturating_sub(1));
    for item in items.iter().skip(1) {
      let value = ctx.alloc_local();
      emit_storage_value(ctx, item, NativeValRepr::F64, &OpenStorage::Boxed)?;
      ctx.emit(Instruction::LocalSet(value));
      values.push(value);
    }
    let list = lists::emit_list_from_locals_desc(ctx, &values, strict_boxed_slot_desc());
    ctx.emit(Instruction::LocalGet(list));
  } else if matches!(expr, Calcit::Proc(CalcitProc::NativeMap)) {
    maps::emit_map_new_strict_boxed(ctx, &[])?;
  } else if let Calcit::List(items) = expr
    && matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
  {
    let map_args = items.iter().skip(1).cloned().collect::<Vec<_>>();
    maps::emit_map_new_strict_boxed(ctx, &map_args)?;
  } else if literal_fields_are_boxable(actual.literal_fields.as_ref())
    && let Some(fields) = actual.literal_fields.as_ref()
  {
    let raw = ctx.alloc_local();
    emit_expr_as_repr(ctx, expr, NativeValRepr::F64)?;
    ctx.emit(Instruction::LocalSet(raw));
    let mut visiting_unions = HashSet::new();
    emit_box_map_by_literal_fields(ctx, raw, fields, &mut visiting_unions)?;
  } else if type_is_boxable_closed_with_hint(&ty, actual.codec_hint.as_ref()) {
    let raw = ctx.alloc_local();
    emit_expr_as_repr(ctx, expr, NativeValRepr::F64)?;
    ctx.emit(Instruction::LocalSet(raw));
    emit_box_f64_by_type_with_hint(ctx, raw, &ty, &actual.storage, actual.codec_hint.as_ref())?;
  } else if !matches!(
    ty.as_ref(),
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Tuple(_)
  ) && ty.resolve_to_union().is_none()
    && ContainerSlotKind::from_type_annotation(&ty) == ContainerSlotKind::ExactHeapPtr
  {
    emit_expr_as_repr(ctx, expr, NativeValRepr::F64)?;
  } else {
    return Err(format!(
      "E_WASM_NIL_TYPE_EVIDENCE: cannot box a scalar of unproven type {}",
      ty.to_brief_string()
    ));
  }
  emit_unbox_f64_to_repr(ctx, repr);
  Ok(())
}

/// Normalize an already-evaluated `f64` local into `OpenStorage::Boxed` for `emit_selected_recur_loop`.
fn emit_box_local_evidence_for_open_storage(ctx: &mut WasmGenCtx, val_f64_local: u32, actual: &WasmTypeEvidence) -> Result<(), String> {
  if storage_already_boxed_for_boxed_slot(&actual.storage) || matches!(actual.annotation.as_ref(), CalcitTypeAnnotation::Never) {
    return Ok(());
  }
  let ty = expand_wasm_value_type(actual.scalar_origin.as_ref().unwrap_or(&actual.annotation));
  if matches!(ty.as_ref(), CalcitTypeAnnotation::Never) {
    return Ok(());
  }
  if literal_fields_are_boxable(actual.literal_fields.as_ref())
    && let Some(fields) = actual.literal_fields.as_ref()
  {
    let mut visiting_unions = HashSet::new();
    emit_box_map_by_literal_fields(ctx, val_f64_local, fields, &mut visiting_unions)?;
    ctx.emit(Instruction::LocalSet(val_f64_local));
    return Ok(());
  }
  if type_is_boxable_closed_with_hint(&ty, actual.codec_hint.as_ref())
    || proven_scalar_kind(&ty).is_some()
    || heap::ScalarKindTag::from_type_annotation(&ty) == heap::ScalarKindTag::NilOrTag
  {
    emit_box_f64_by_type_with_hint(ctx, val_f64_local, &ty, &actual.storage, actual.codec_hint.as_ref())?;
    ctx.emit(Instruction::LocalSet(val_f64_local));
    return Ok(());
  }
  if !matches!(
    ty.as_ref(),
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Tuple(_)
  ) && ty.resolve_to_union().is_none()
    && ContainerSlotKind::from_type_annotation(&ty) == ContainerSlotKind::ExactHeapPtr
  {
    return Ok(());
  }
  Err(format!(
    "E_WASM_NIL_TYPE_EVIDENCE: cannot box a scalar of unproven type {}",
    ty.to_brief_string()
  ))
}

// Branches and loop back edges must agree on the representation at their join.
fn emit_storage_value(ctx: &mut WasmGenCtx, expr: &Calcit, repr: NativeValRepr, expected: &OpenStorage) -> Result<(), String> {
  if *expected == OpenStorage::Unspecified || expression_definitely_diverges(expr) {
    return emit_expr_as_repr(ctx, expr, repr);
  }
  let actual = infer_wasm_evidence(ctx, expr);
  if actual.storage == *expected || matches!(actual.annotation.as_ref(), CalcitTypeAnnotation::Never) {
    return emit_expr_as_repr(ctx, expr, repr);
  }
  match expected {
    OpenStorage::Boxed => emit_literal_or_typed_boxed(ctx, expr, &actual, repr),
    OpenStorage::List(slots) => {
      let Calcit::List(items) = expr else {
        return Err("E_WASM_NIL_TYPE_EVIDENCE: cannot prove matching list storage across control flow".into());
      };
      if !matches!(items.first(), Some(Calcit::Proc(CalcitProc::List))) || items.len() != slots.len() + 1 {
        return Err("E_WASM_NIL_TYPE_EVIDENCE: cannot prove matching list storage across control flow".into());
      }
      let mut values = Vec::with_capacity(slots.len());
      let mut kind = ContainerSlotKind::EmptyUntyped;
      for (item, slot) in items.iter().skip(1).zip(slots.iter()) {
        let value = ctx.alloc_local();
        emit_storage_value(ctx, item, NativeValRepr::F64, slot)?;
        ctx.emit(Instruction::LocalSet(value));
        values.push(value);
        kind = kind.join(if *slot == OpenStorage::RawScalar {
          ContainerSlotKind::PureScalar
        } else if *slot == OpenStorage::Unspecified {
          ContainerSlotKind::infer_expr_slot_kind(ctx, item)
        } else {
          ContainerSlotKind::ExactHeapPtr
        });
      }
      let list = emit_list_from_locals_typed(ctx, &values, kind);
      ctx.emit(Instruction::LocalGet(list));
      emit_unbox_f64_to_repr(ctx, repr);
      Ok(())
    }
    OpenStorage::ListOf(slot) => {
      if **slot == OpenStorage::Boxed {
        if matches!(actual.storage, OpenStorage::Boxed)
          || matches!(&actual.storage, OpenStorage::ListOf(inner) if **inner == OpenStorage::Boxed)
        {
          return emit_expr_as_repr(ctx, expr, repr);
        }
        return emit_literal_or_typed_boxed(ctx, expr, &actual, repr);
      }
      if matches!(expr, Calcit::Proc(CalcitProc::List)) {
        emit_list_new(ctx, &[])?;
        emit_unbox_f64_to_repr(ctx, repr);
        Ok(())
      } else if let Calcit::List(items) = expr
        && matches!(items.first(), Some(Calcit::Proc(CalcitProc::List)))
      {
        let mut values = Vec::with_capacity(items.len().saturating_sub(1));
        let mut kind = ContainerSlotKind::EmptyUntyped;
        for item in items.iter().skip(1) {
          let value = ctx.alloc_local();
          emit_storage_value(ctx, item, NativeValRepr::F64, slot)?;
          ctx.emit(Instruction::LocalSet(value));
          values.push(value);
          kind = kind.join(if **slot == OpenStorage::RawScalar {
            ContainerSlotKind::PureScalar
          } else if **slot == OpenStorage::Unspecified {
            ContainerSlotKind::infer_expr_slot_kind(ctx, item)
          } else {
            ContainerSlotKind::ExactHeapPtr
          });
        }
        let list = emit_list_from_locals_typed(ctx, &values, kind);
        ctx.emit(Instruction::LocalGet(list));
        emit_unbox_f64_to_repr(ctx, repr);
        Ok(())
      } else if **slot == OpenStorage::Unspecified
        || matches!(&actual.storage, OpenStorage::List(slots) if slots.iter().all(|s| s == slot.as_ref()))
        || matches!(&actual.storage, OpenStorage::ListOf(inner) if *inner == *slot)
      {
        emit_expr_as_repr(ctx, expr, repr)
      } else {
        Err("E_WASM_NIL_TYPE_EVIDENCE: cannot prove matching aggregate storage across control flow".into())
      }
    }
    OpenStorage::Variant(expected_tag, _) => {
      if actual.storage == OpenStorage::Unspecified
        && let Calcit::List(items) = expr
        && matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)))
        && matches!(items.get(2), Some(Calcit::Tag(t)) if t.ref_str() != expected_tag.as_ref())
        && items.len() == 3
      {
        emit_expr_as_repr(ctx, expr, repr)
      } else {
        Err("E_WASM_NIL_TYPE_EVIDENCE: cannot prove matching aggregate storage across control flow".into())
      }
    }
    OpenStorage::MapValues(slot) if **slot == OpenStorage::Boxed => {
      if actual.storage.map_has_boxed_values() || actual.storage == OpenStorage::Boxed {
        emit_expr_as_repr(ctx, expr, repr)
      } else {
        emit_literal_or_typed_boxed(ctx, expr, &actual, repr)
      }
    }
    OpenStorage::MapValues(_) => Err("E_WASM_NIL_TYPE_EVIDENCE: cannot prove matching aggregate storage across control flow".into()),
    OpenStorage::RawScalar if expr_is_guaranteed_unboxed_scalar(ctx, expr) => emit_expr_as_repr(ctx, expr, repr),
    OpenStorage::RawScalar => Err("E_WASM_NIL_TYPE_EVIDENCE: unproven raw scalar storage".into()),
    OpenStorage::Unspecified => unreachable!(),
  }
}

/// Evaluate an expression directly into `dst_repr`, avoiding redundant f64 boxing
/// on locals, literals, calls with native signatures, and unboxed struct/enum ops.
fn emit_expr_as_repr(ctx: &mut WasmGenCtx, expr: &Calcit, dst_repr: NativeValRepr) -> Result<(), String> {
  if dst_repr == NativeValRepr::F64 {
    return emit_expr(ctx, expr);
  }
  match expr {
    Calcit::Bool(b) if dst_repr == NativeValRepr::BoolI32 => {
      ctx.emit(Instruction::I32Const(i32::from(*b)));
      return Ok(());
    }
    Calcit::Nil | Calcit::Unit if matches!(dst_repr, NativeValRepr::UnitI32 | NativeValRepr::BoolI32) => {
      ctx.emit(Instruction::I32Const(0));
      return Ok(());
    }
    Calcit::Number(n) if n.is_finite() && n.fract() == 0.0 => match dst_repr {
      NativeValRepr::Int32S if (-2_147_483_648.0..=2_147_483_647.0).contains(n) => {
        ctx.emit(Instruction::I32Const(*n as i32));
        return Ok(());
      }
      NativeValRepr::UInt32 if (0.0..=4_294_967_295.0).contains(n) => {
        ctx.emit(Instruction::I32Const((*n as u32) as i32));
        return Ok(());
      }
      NativeValRepr::Int64S if (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(n) => {
        ctx.emit(Instruction::I64Const(*n as i64));
        return Ok(());
      }
      NativeValRepr::UInt64 if (0.0..=9_007_199_254_740_991.0).contains(n) => {
        ctx.emit(Instruction::I64Const((*n as u64) as i64));
        return Ok(());
      }
      _ => {}
    },
    Calcit::Tag(t) if dst_repr == NativeValRepr::TagI32 => {
      let tag_str = t.to_string();
      let id = *ctx
        .tag_index
        .get(&tag_str)
        .ok_or_else(|| format!("unknown tag in WASM codegen: {tag_str}"))?;
      ctx.emit(Instruction::I32Const(id as i32));
      return Ok(());
    }
    Calcit::Str(s) if dst_repr == NativeValRepr::HeapPtrI32 => {
      let ptr = *ctx
        .string_pool
        .get(s.as_ref())
        .ok_or_else(|| format!("string literal not found in pool: {s}"))?;
      ctx.emit(Instruction::I32Const(ptr as i32));
      return Ok(());
    }
    Calcit::Local(local) => {
      let name = &*local.sym;
      let local_ty = expand_wasm_value_type(&local.type_info);
      let boxed_scalar = ctx.local_types.get(name).and_then(|ev| {
        (ev.storage == OpenStorage::Boxed && proven_scalar_kind(&local_ty).is_some()).then(|| {
          (
            type_evidence::local_narrows_open_bound(ev, local),
            ScalarKindTag::from_type_annotation(&local_ty),
          )
        })
      });
      if ctx.lambda_locals.contains_key(name) || matches!(boxed_scalar, Some((true, _))) {
        emit_expr(ctx, expr)?;
        emit_unbox_f64_to_repr(ctx, dst_repr);
        return Ok(());
      }
      if let Some((false, scalar_tag)) = boxed_scalar
        && dst_repr != NativeValRepr::BoolI32
      {
        emit_expr(ctx, expr)?;
        let tmp = ctx.alloc_local();
        ctx.emit(Instruction::LocalSet(tmp));
        heap::emit_unbox_local_by_scalar_tag(ctx, tmp, scalar_tag);
        ctx.emit(Instruction::LocalGet(tmp));
        emit_unbox_f64_to_repr(ctx, dst_repr);
        return Ok(());
      }
      let idx = *ctx.locals.get(name).ok_or_else(|| format!("undefined local variable: {name}"))?;
      if dst_repr == NativeValRepr::BoolI32
        && ctx.local_repr(idx) == NativeValRepr::F64
        && !expr_is_guaranteed_unboxed_scalar(ctx, expr)
      {
        emit_value_is_truthy_i32(ctx, idx);
      } else {
        ctx.emit_local_as_repr(idx, dst_repr);
      }
      return Ok(());
    }
    Calcit::Import(import)
      if import.ns.as_ref() == calcit_core::calcit::CORE_NS
        && import.def.as_ref() == "do"
        && !ctx.fn_index.contains_key(&format!("{}/{}", import.ns, import.def)) =>
    {
      emit_unit_const_repr(ctx, dst_repr);
      return Ok(());
    }
    Calcit::Import(import) => {
      let qualified = format!("{}/{}", import.ns, import.def);
      if !ctx.atom_globals.contains_key(&qualified)
        && import.def.as_ref() != "{}"
        && import.def.as_ref() != "[]"
        && resolve_struct_ref(expr).is_err()
        && resolve_enum_ref(expr).is_err()
        && !ctx.fn_index.contains_key(&qualified)
        && let Some(value_expr) = ctx.value_imports.get(&qualified).cloned()
      {
        return emit_expr_as_repr(ctx, &value_expr, dst_repr).map_err(|reason| format!("{reason} (imported value `{qualified}`)"));
      }
    }
    Calcit::List(xs) if !xs.is_empty() => {
      return emit_call_expr_as_repr(ctx, xs, dst_repr);
    }
    _ => {}
  }

  emit_expr(ctx, expr)?;
  if dst_repr == NativeValRepr::BoolI32 && !expr_is_guaranteed_unboxed_scalar(ctx, expr) {
    let tmp = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(tmp));
    emit_value_is_truthy_i32(ctx, tmp);
  } else {
    emit_unbox_f64_to_repr(ctx, dst_repr);
  }
  Ok(())
}

fn is_core_special_call_name(name: &str) -> bool {
  name.parse::<CalcitProc>().is_ok()
    || matches!(
      name,
      "="
        | "not="
        | "union"
        | "difference"
        | "intersection"
        | "include"
        | "exclude"
        | "pairs-map"
        | "merge"
        | "fold"
        | "reduce"
        | "foldl-compare"
        | "map"
        | "&list:map"
        | "map-indexed"
        | "&list:map-indexed"
        | "each"
        | "filter"
        | "&list:filter"
        | "&set:filter"
        | "any?"
        | "every?"
        | "find"
        | "find-index"
        | "concat"
        | "deref"
        | "str"
        | "str-spaced"
        | "filter-not"
        | "dissoc"
        | "conj"
        | "update"
        | "mapcat"
        | "repeat"
        | "interleave"
        | "zipmap"
        | "intersperse"
        | "join-string"
        | "let"
        | "filter-map-kv"
        | "try-parse-json"
        | "json:parse"
        | "nil->option"
        | "'"
    )
}

/// Emit instructions for a call expression with an expected native representation.
fn emit_call_expr_as_repr(ctx: &mut WasmGenCtx, xs: &calcit_core::calcit::CalcitList, dst_repr: NativeValRepr) -> Result<(), String> {
  let head = &xs[0];
  let args_list: Vec<Calcit> = xs.drop_left().to_vec();

  if dst_repr != NativeValRepr::F64
    && (matches!(head, Calcit::Local(_)) || matches!(head, Calcit::Symbol { sym, .. } if ctx.locals.contains_key(sym.as_ref())))
    && let Some(definition) = resolve_known_function_value(ctx, head)
  {
    let mut call = vec![Calcit::Import(definition)];
    call.extend(args_list);
    return emit_call_expr_as_repr(ctx, &calcit_core::calcit::CalcitList::from(&call[..]), dst_repr);
  }

  if dst_repr != NativeValRepr::F64
    && !matches!(head, Calcit::Syntax(syn, _) if *syn != CalcitSyntax::DynBox)
    && !args_list
      .iter()
      .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
    && (args_list.iter().any(|arg| selected_local(ctx, arg).is_some())
      || args_list.iter().any(|arg| impl_alternatives(ctx, arg).is_some()))
  {
    emit_call_expr(ctx, xs)?;
    emit_unbox_f64_to_repr(ctx, dst_repr);
    return Ok(());
  }

  match head {
    Calcit::Syntax(CalcitSyntax::If, _) if dst_repr != NativeValRepr::F64 => return emit_if_as_repr(ctx, &args_list, dst_repr),
    Calcit::Syntax(CalcitSyntax::CoreLet, _) if dst_repr != NativeValRepr::F64 => {
      return emit_let_as_repr(ctx, &args_list, dst_repr);
    }
    Calcit::Syntax(CalcitSyntax::HintFn, _) if dst_repr == NativeValRepr::UnitI32 => {
      ctx.emit(Instruction::I32Const(0));
      return Ok(());
    }
    Calcit::Proc(CalcitProc::Not) if dst_repr == NativeValRepr::BoolI32 => {
      return emit_not_as_i32(ctx, &args_list);
    }
    Calcit::Proc(CalcitProc::NativeLessThan) if dst_repr == NativeValRepr::BoolI32 && args_list.len() == 2 => {
      return emit_numeric_cmp_as_i32(ctx, true, &args_list);
    }
    Calcit::Proc(CalcitProc::NativeGreaterThan) if dst_repr == NativeValRepr::BoolI32 && args_list.len() == 2 => {
      return emit_numeric_cmp_as_i32(ctx, false, &args_list);
    }
    Calcit::Proc(CalcitProc::Identical) if dst_repr == NativeValRepr::BoolI32 && args_list.len() == 2 => {
      return emit_identical_as_i32(ctx, &args_list);
    }
    Calcit::Proc(CalcitProc::NativeEquals) if dst_repr == NativeValRepr::BoolI32 && args_list.len() == 2 => {
      return emit_equals_as_i32(ctx, &args_list);
    }
    Calcit::Proc(CalcitProc::NativeStruct) if dst_repr == NativeValRepr::HeapPtrI32 => {
      let ptr = emit_struct_new_raw_i32(ctx, &args_list)?;
      ctx.emit(Instruction::LocalGet(ptr));
      return Ok(());
    }
    Calcit::Proc(CalcitProc::NativeStructNth) if dst_repr != NativeValRepr::F64 => {
      return emit_struct_nth_as_repr(ctx, &args_list, dst_repr);
    }
    Calcit::Proc(CalcitProc::NativeEnum) if dst_repr == NativeValRepr::HeapPtrI32 => {
      let ptr = emit_enum_new_raw_i32(ctx, &args_list)?;
      ctx.emit(Instruction::LocalGet(ptr));
      return Ok(());
    }
    Calcit::Proc(CalcitProc::NativeNamedEnumNew) if dst_repr == NativeValRepr::HeapPtrI32 => {
      let ptr = emit_named_enum_new_raw_i32(ctx, &args_list)?;
      ctx.emit(Instruction::LocalGet(ptr));
      return Ok(());
    }
    Calcit::Proc(CalcitProc::NativeEnumNth) if dst_repr != NativeValRepr::F64 => {
      return emit_enum_nth_as_repr(ctx, &args_list, dst_repr);
    }
    Calcit::Method(name, MethodKind::Invoke(_))
      if dst_repr != NativeValRepr::F64 && matches!(name.as_ref(), "some?" | "none?" | "unwrap" | "unwrap-or") =>
    {
      let qualified = format!("calcit.core/option:{name}");
      if try_emit_direct_niche_option_call(ctx, &qualified, &args_list, dst_repr)? {
        return Ok(());
      }
    }
    Calcit::Import(import)
      if dst_repr != NativeValRepr::F64
        && import.ns.as_ref() == calcit_core::calcit::CORE_NS
        && matches!(
          import.def.as_ref(),
          "option:some?" | "option:none?" | "option:unwrap" | "option:unwrap-or"
        ) =>
    {
      let qualified = format!("calcit.core/{}", import.def);
      if try_emit_direct_niche_option_call(ctx, &qualified, &args_list, dst_repr)? {
        return Ok(());
      }
    }
    Calcit::Import(import)
      if dst_repr != NativeValRepr::F64 && import.ns.as_ref() == calcit_core::calcit::CORE_NS && import.def.as_ref() == "do" =>
    {
      return emit_body_as_repr(ctx, &args_list, dst_repr);
    }
    Calcit::Import(import)
      if dst_repr == NativeValRepr::BoolI32
        && import.ns.as_ref() == calcit_core::calcit::CORE_NS
        && import.def.as_ref() == "="
        && args_list.len() == 2 =>
    {
      return emit_equals_as_i32(ctx, &args_list);
    }
    Calcit::Import(import)
      if dst_repr == NativeValRepr::BoolI32
        && import.ns.as_ref() == calcit_core::calcit::CORE_NS
        && import.def.as_ref() == "not="
        && args_list.len() == 2 =>
    {
      emit_equals_as_i32(ctx, &args_list)?;
      ctx.emit(Instruction::I32Eqz);
      return Ok(());
    }
    _ => {}
  }

  // Try direct call to a function with native signature when dst_repr != F64
  if dst_repr != NativeValRepr::F64 && !args_list.iter().any(|a| resolve_inline_closure(ctx, a).is_some()) {
    match head {
      Calcit::Import(import) => {
        let qualified = format!("{}/{}", import.ns, import.def);
        let is_core_special = import.ns.as_ref() == calcit_core::calcit::CORE_NS && is_core_special_call_name(import.def.as_ref());
        if !is_core_special
          && !ctx.value_imports.contains_key(&qualified)
          && let Some(&fn_idx) = ctx.fn_index.get(&qualified).or_else(|| ctx.fn_index.get(import.def.as_ref()))
        {
          if emit_specialized_static_call(ctx, &qualified, &args_list)? {
            emit_unbox_f64_to_repr(ctx, dst_repr);
            return Ok(());
          }
          let target_arity = ctx
            .fn_arity
            .get(&qualified)
            .or_else(|| ctx.fn_arity.get(import.def.as_ref()))
            .copied()
            .unwrap_or(args_list.len() as u32);
          let rest_fixed = ctx
            .fn_has_rest
            .get(&qualified)
            .or_else(|| ctx.fn_has_rest.get(import.def.as_ref()))
            .copied();
          return emit_direct_fn_call(ctx, fn_idx, target_arity, rest_fixed, &args_list, dst_repr);
        }
      }
      Calcit::Symbol { sym, info, .. } => {
        let name = sym.as_ref();
        let qualified = format!("{}/{}", info.at_ns, name);
        let is_reserved = matches!(name, "println" | "eprintln" | "echo")
          || ctx.lambda_locals.contains_key(name)
          || ctx.locals.contains_key(name)
          || is_core_special_call_name(name)
          || ctx.value_imports.contains_key(&qualified);
        let target_name = if ctx.fn_index.contains_key(&qualified) {
          qualified.as_str()
        } else {
          name
        };
        if !is_reserved && let Some(&fn_idx) = ctx.fn_index.get(target_name) {
          if emit_specialized_static_call(ctx, target_name, &args_list)? {
            emit_unbox_f64_to_repr(ctx, dst_repr);
            return Ok(());
          }
          let target_arity = ctx.fn_arity.get(target_name).copied().unwrap_or(args_list.len() as u32);
          let rest_fixed = ctx.fn_has_rest.get(target_name).copied();
          return emit_direct_fn_call(ctx, fn_idx, target_arity, rest_fixed, &args_list, dst_repr);
        }
      }
      Calcit::Fn { info, .. } => {
        if let Some(def_ref) = &info.def_ref {
          let qualified = format!("{}/{}", def_ref.def_ns, def_ref.def_name);
          let is_core_hof =
            def_ref.def_ns.as_ref() == calcit_core::calcit::CORE_NS && is_core_special_call_name(def_ref.def_name.as_ref());
          if !is_core_hof && let Some(&fn_idx) = ctx.fn_index.get(&qualified).or_else(|| ctx.fn_index.get(def_ref.def_name.as_ref())) {
            if emit_specialized_static_call(ctx, &qualified, &args_list)? {
              emit_unbox_f64_to_repr(ctx, dst_repr);
              return Ok(());
            }
            let target_arity = ctx
              .fn_arity
              .get(&qualified)
              .or_else(|| ctx.fn_arity.get(def_ref.def_name.as_ref()))
              .copied()
              .unwrap_or(args_list.len() as u32);
            let rest_fixed = ctx
              .fn_has_rest
              .get(&qualified)
              .or_else(|| ctx.fn_has_rest.get(def_ref.def_name.as_ref()))
              .copied();
            return emit_direct_fn_call(ctx, fn_idx, target_arity, rest_fixed, &args_list, dst_repr);
          }
        }
      }
      _ => {}
    }
  }

  emit_call_expr(ctx, xs)?;
  if dst_repr == NativeValRepr::BoolI32 && !expr_is_guaranteed_unboxed_scalar(ctx, &Calcit::List(Arc::new(xs.clone()))) {
    let tmp = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(tmp));
    emit_value_is_truthy_i32(ctx, tmp);
  } else {
    emit_unbox_f64_to_repr(ctx, dst_repr);
  }
  Ok(())
}

/// Call `fn_idx`, unboxing arguments into `fn_signatures[fn_idx]` slots when present
/// and adapting its return value into `dst_repr`.
fn emit_direct_fn_call(
  ctx: &mut WasmGenCtx,
  fn_idx: u32,
  target_arity: u32,
  rest_fixed: Option<u32>,
  args: &[Calcit],
  dst_repr: NativeValRepr,
) -> Result<(), String> {
  if rest_fixed.is_none()
    && let Some(sig) = ctx.fn_signatures.get(&fn_idx).cloned()
  {
    if args.len() != sig.params.len() {
      return Err(format!("call arity mismatch: expected {}, got {}", sig.params.len(), args.len()));
    }
    for (arg, &param_repr) in args.iter().zip(&sig.params) {
      emit_expr_as_repr(ctx, arg, param_repr)?;
    }
    ctx.emit(Instruction::Call(fn_idx));
    emit_convert_repr(ctx, sig.result, dst_repr);
    return Ok(());
  }
  emit_call_args(ctx, args, target_arity, rest_fixed)?;
  ctx.emit(Instruction::Call(fn_idx));
  emit_unbox_f64_to_repr(ctx, dst_repr);
  Ok(())
}

/// Adapt `target_arity` pre-pushed `f64` stack arguments when calling `fn_idx` from spread dispatch.
fn emit_call_fn_with_f64_stack_args(ctx: &mut WasmGenCtx, fn_idx: u32, target_arity: u32) {
  let Some(sig) = ctx.fn_signatures.get(&fn_idx).cloned() else {
    ctx.emit(Instruction::Call(fn_idx));
    return;
  };
  let mut temps = Vec::with_capacity(target_arity as usize);
  for _ in 0..target_arity {
    temps.push(ctx.alloc_local());
  }
  for &tmp in temps.iter().rev() {
    ctx.emit(Instruction::LocalSet(tmp));
  }
  for (idx, tmp) in temps.into_iter().enumerate() {
    let dst = sig.params.get(idx).copied().unwrap_or(NativeValRepr::F64);
    ctx.emit(Instruction::LocalGet(tmp));
    emit_unbox_f64_to_repr(ctx, dst);
  }
  ctx.emit(Instruction::Call(fn_idx));
  emit_box_repr_to_f64(ctx, sig.result);
}

/// Emit instructions for a call expression.
fn emit_call_expr(ctx: &mut WasmGenCtx, xs: &calcit_core::calcit::CalcitList) -> Result<(), String> {
  let head = &xs[0];
  let args_list: Vec<Calcit> = xs.drop_left().to_vec();

  if (matches!(head, Calcit::Local(_)) || matches!(head, Calcit::Symbol { sym, .. } if ctx.locals.contains_key(sym.as_ref())))
    && let Some(definition) = resolve_known_function_value(ctx, head)
  {
    let mut call = vec![Calcit::Import(definition)];
    call.extend(args_list);
    return emit_call_expr(ctx, &calcit_core::calcit::CalcitList::from(&call[..]));
  }

  if !matches!(head, Calcit::Syntax(syn, _) if *syn != CalcitSyntax::DynBox)
    && !args_list
      .iter()
      .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    if let Some((name, index)) = args_list.iter().find_map(|arg| selected_local(ctx, arg)) {
      let name = name.to_owned();
      return emit_call_per_selected_impl(ctx, xs, &name, index);
    }
    if let Some(join) = args_list.iter().position(|arg| impl_alternatives(ctx, arg).is_some()) {
      return emit_call_binding_impl_join(ctx, xs, join);
    }
  }

  match head {
    Calcit::Syntax(syn, _) => match syn {
      CalcitSyntax::CallSpread => emit_call_spread(ctx, &args_list),
      CalcitSyntax::If => emit_if(ctx, &args_list),
      CalcitSyntax::CoreLet => emit_let(ctx, &args_list),
      CalcitSyntax::AnyBox => any_box::emit_any_box(ctx, &args_list),
      CalcitSyntax::AnyDowncast => any_box::emit_any_downcast(ctx, &args_list),
      CalcitSyntax::Match => emit_match(ctx, &args_list, &Calcit::from(xs.to_vec())),
      CalcitSyntax::HintFn => {
        // hint-fn is metadata-only; emit nothing (0.0 placeholder)
        ctx.emit(f64_const(0.0));
        Ok(())
      }
      CalcitSyntax::AssertType => {
        // assert-type checks type at preprocess time; unbox open JSON scalar boxes
        // when narrowing to a concrete scalar representation.
        if args_list.is_empty() {
          return Err("assert-type expects at least 1 arg".into());
        }
        if matches!(&args_list[0], Calcit::Local(local) if ctx.lambda_locals.contains_key(local.sym.as_ref()))
          || matches!(&args_list[0], Calcit::Symbol { sym, .. } if ctx.lambda_locals.contains_key(sym.as_ref()))
        {
          return emit_expr(ctx, &args_list[0]);
        }
        if args_list.len() == 2 {
          let src_ev = infer_wasm_evidence(ctx, &args_list[0]);
          let target = expand_wasm_value_type(&CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&args_list[1], &[]));
          if let Some(boxed_storage) = assert_type_target_open_storage_for_expr(ctx, &args_list[0], &src_ev, &target)
            && !matches!(target.as_ref(), CalcitTypeAnnotation::Dynamic)
          {
            return emit_storage_value(ctx, &args_list[0], NativeValRepr::F64, &boxed_storage);
          }
          let src_ty = expand_wasm_value_type(src_ev.scalar_origin.as_ref().unwrap_or(&src_ev.annotation));
          if nil_type_evidence_is_open(&src_ty) {
            emit_expr(ctx, &args_list[0])?;
            let value_local = ctx.alloc_local();
            ctx.emit(Instruction::LocalSet(value_local));
            match target.as_ref() {
              CalcitTypeAnnotation::Bool => emit_unbox_scalar_if_tag(ctx, value_local, "bool", false),
              CalcitTypeAnnotation::Nil => emit_unbox_scalar_if_tag(ctx, value_local, "nil", true),
              CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
                emit_unbox_scalar_if_tag(ctx, value_local, "number", false)
              }
              _ => {}
            }
            ctx.emit(Instruction::LocalGet(value_local));
            return Ok(());
          }
        }
        emit_expr(ctx, &args_list[0])
      }
      // Proven widening and erasure preserve the existing scalar value.
      // Reinterpretation cannot restore the identity erased by the f64 ABI.
      CalcitSyntax::UnsafeCoerce => {
        if args_list.len() != 2 {
          return Err("unsafe-coerce expects a value and type annotation".into());
        }
        let target = CalcitTypeAnnotation::parse_type_annotation_form(&args_list[1]);
        if matches!(target.as_ref(), CalcitTypeAnnotation::Dynamic)
          || infer_wasm_static_type(ctx, &args_list[0]).is_some_and(|actual| actual == target || actual.is_proven_for(&target))
        {
          emit_expr(ctx, &args_list[0])
        } else {
          Err("E_WASM_UNSUPPORTED_JS_FFI: unsafe-coerce cannot preserve value identity in the current scalar WASM ABI".into())
        }
      }
      CalcitSyntax::TryParseCirruEdnAs => edn_parse::emit_try_parse_cirru_edn_as(ctx, &args_list),
      CalcitSyntax::ParseCirruEdnAs => edn_parse::emit_parse_cirru_edn_as(ctx, &args_list),
      CalcitSyntax::TryDecodeMapAs => edn_parse::emit_try_decode_map_as(ctx, &args_list),
      CalcitSyntax::DecodeMapAs => edn_parse::emit_decode_map_as(ctx, &args_list),
      CalcitSyntax::EncodeMapAs => edn_parse::emit_encode_map_as(ctx, &args_list),
      CalcitSyntax::DynBox => dyn_trait::emit_dyn_box(ctx, &args_list),
      CalcitSyntax::JsCast | CalcitSyntax::TryJsCast | CalcitSyntax::TryJs => {
        Err(format!("{syn} is not yet supported in WASM codegen"))
      }
      CalcitSyntax::Defn => {
        let full_expr = Calcit::List(Arc::new(xs.clone()));
        closure::emit_defn_value(ctx, &xs.to_vec(), &full_expr)
      }
      CalcitSyntax::Quote | CalcitSyntax::Quasiquote => {
        Err(format!("E_WASM_UNSUPPORTED: unsupported runtime {syn} value in WASM"))
      }
      CalcitSyntax::Reset => {
        // Evaluate the receiver and replacement once and return the assigned value.
        if args_list.len() != 2 {
          return Err(format!("reset! expects 2 args, got {}", args_list.len()));
        }
        let Some((qualified, global_idx)) = direct_definition_reference(&args_list[0])
          .and_then(|name| ctx.atom_globals.get(&name).map(|global| (name, global.index)))
        else {
          return emit_ref_reset(ctx, &args_list[0], &args_list[1]);
        };
        let scalar_reset = ctx.atom_is_scalar.get(&qualified) == Some(&true)
          || infer_wasm_static_type(ctx, &args_list[1])
            .is_some_and(|ty| proven_scalar_kind(&expand_wasm_value_type(&ty)).is_some());
        emit_expr(ctx, &args_list[1])?;
        if !scalar_reset && let Some(&commit_idx) = ctx.runtime_fn_index.get("__rt_commit_defref") {
          ctx.emit(Instruction::Call(commit_idx));
        }
        // Store new (possibly promoted) value in global, and leave it on stack as return value
        let tmp = ctx.alloc_local();
        ctx.emit(Instruction::LocalTee(tmp));
        ctx.emit(Instruction::GlobalSet(global_idx));
        let resets_to_null = matches!(&args_list[1], Calcit::Nil | Calcit::Unit | Calcit::Bool(false))
          || matches!(&args_list[1], Calcit::Number(n) if *n == 0.0);
        if resets_to_null {
          ctx.reset_initialized_atoms.remove(&qualified);
        } else {
          ctx.reset_initialized_atoms.insert(qualified);
        }
        ctx.emit(Instruction::LocalGet(tmp));
        Ok(())
      }
      CalcitSyntax::Try => Err(
        "E_WASM_UNSUPPORTED_TRY: `try` is not supported on WASM/WASI; return nominal `Result` (`Result :ok` / `Result :err` with `match`) for recoverable errors and reserve `raise` for unrecoverable traps".into(),
      ),
      _ => Err(format!("E_WASM_UNSUPPORTED: unsupported syntax in WASM: {syn}")),
    },
    Calcit::Proc(proc) => emit_proc_call(ctx, proc, &args_list),
    Calcit::Method(name, kind) => match kind {
      MethodKind::Invoke(_) => {
        if let Some(receiver) = args_list.first().and_then(|arg| infer_wasm_value_evidence(ctx, arg)) {
          if let Some(callable) = resolve_runtime_method_callable(
            &receiver.annotation,
            has_effective_exact_impls(ctx, &receiver),
            name,
            &ctx.source_ns,
          )
          .map_err(|error| format!("E_WASM_TRAIT_RESOLUTION: {error}"))?
          {
            return emit_resolved_method_call(ctx, callable, &args_list);
          }
          let expanded_receiver = expand_wasm_value_type(&receiver.annotation);
          if let Some(union_def) = expanded_receiver.resolve_to_union() {
            let source_ns = ctx.source_ns.clone();
            return emit_closed_union_dispatch(ctx, &union_def, None, name.as_ref(), &args_list, &source_ns);
          }
        }
        emit_method_invoke(ctx, name.as_ref(), &args_list)
      }
      _ => Err(format!("E_WASM_UNSUPPORTED: unsupported method in WASM: .{name}")),
    },
    Calcit::Import(import) => {
      // `do` is a sequencing form in calcit.core — emit all args, return last
      if import.ns.as_ref() == calcit_core::calcit::CORE_NS && import.def.as_ref() == "do" {
        return emit_body(ctx, &args_list);
      }
      // High-level set wrappers use reduce+lambda which can't be
      // compiled to WASM directly. Intercept and inline native 2+ arg set operations.
      if import.ns.as_ref() == "calcit.core" {
        // Native placeholders may remain imports when WASM consumes a source
        // form instead of the fully lowered expression. Resolve their current
        // public names through CalcitProc so ABI renames do not silently turn
        // supported operations into skipped functions.
        if let Some(proc) = CalcitProc::parse_source_proc(&import.def) {
          return emit_proc_call(ctx, &proc, &args_list);
        }
        match import.def.as_ref() {
          "=" => return emit_variadic_equals(ctx, &args_list),
          "not=" => return emit_not_equals(ctx, &args_list),
          "union" => return emit_set_op_variadic(ctx, &args_list, SetOpKind::Union),
          "difference" => return emit_set_op_variadic(ctx, &args_list, SetOpKind::Difference),
          "intersection" => return emit_set_op_variadic(ctx, &args_list, SetOpKind::Intersection),
          "include" => return emit_set_op_variadic(ctx, &args_list, SetOpKind::Include),
          "exclude" => return emit_set_op_variadic(ctx, &args_list, SetOpKind::Exclude),
          "pairs-map" => return emit_pairs_map(ctx, &args_list),
          "merge" => return emit_map_merge_variadic(ctx, &args_list),
          // Seeded fold aliases lower to the same loop for proc/import callees.
          "fold" | "reduce" if args_list.len() == 3 => return emit_foldl(ctx, &args_list),
          // `foldl-compare xs acc f` → inline comparison loop.
          "foldl-compare" if args_list.len() == 3 => return emit_foldl_compare(ctx, &args_list),
          // Unary HOF intercepts — callee 'f' would be unresolvable inside core defs.
          "map" | "&list:map" if args_list.len() == 2 => return emit_map(ctx, &args_list),
          "map-indexed" | "&list:map-indexed" if args_list.len() == 2 => return emit_map_indexed(ctx, &args_list),
          "each" if args_list.len() == 2 => return emit_each(ctx, &args_list),
          "filter" | "&list:filter" | "&set:filter" if args_list.len() == 2 => return emit_filter(ctx, &args_list),
          "any?" if args_list.len() == 2 => return emit_any(ctx, &args_list),
          "every?" if args_list.len() == 2 => return emit_every(ctx, &args_list),
          "find" if args_list.len() == 2 => return emit_find(ctx, &args_list),
          "find-index" if args_list.len() == 2 => return emit_find_index(ctx, &args_list),
          // `concat` takes variadic lists — intercept to emit variadic list concat.
          "concat" => return emit_list_concat(ctx, &args_list),
          // Direct global reads keep their fast path; other Ref values use their cell handle.
          "deref" if args_list.len() == 1 => return emit_ref_deref(ctx, &args_list[0]),
          // `str` / `str-spaced` — variadic string concat; core defs use (&syntax &) which is unsupported.
          "str" if !args_list.is_empty() => return emit_str_variadic(ctx, &args_list),
          "str-spaced" if !args_list.is_empty() => return emit_str_spaced(ctx, &args_list),
          // `filter-not` — keep elements where f(elem) is falsy.
          "filter-not" if args_list.len() == 2 => return emit_filter_not(ctx, &args_list),
          // `dissoc` — delegated to map dissoc when the receiver is statically a Map.
          "dissoc"
            if args_list.len() >= 2
              && infer_wasm_static_type(ctx, &args_list[0]).is_some_and(|ty| {
                matches!(
                  CalcitTypeAnnotation::expand_schema_alias(&ty).as_ref(),
                  CalcitTypeAnnotation::Map(_, _)
                )
              }) =>
          {
            return emit_map_dissoc(ctx, &args_list);
          }
          // `conj` — append one or more elements to a list.
          "conj" if args_list.len() >= 2 => return emit_conj(ctx, &args_list),
          // `update` — rewrite a List/Map/Enum slot with f(old value) when it exists.
          "update" if args_list.len() == 3 => return emit_update(ctx, &args_list),
          // `mapcat xs f` — map then flatten one level.
          "mapcat" if args_list.len() == 2 => return emit_mapcat(ctx, &args_list),
          // Simple loop implementations for HOF-based definitions.
          "repeat" if args_list.len() == 2 => return emit_repeat(ctx, &args_list),
          "interleave" if args_list.len() == 2 => return emit_interleave(ctx, &args_list),
          "zipmap" if args_list.len() == 2 => return emit_zipmap(ctx, &args_list),
          "intersperse" if args_list.len() == 2 => return emit_join(ctx, &args_list),
          "join-string" if args_list.len() == 2 => return emit_join_string(ctx, &args_list),
          // `let` — multi-binding form: (let ((name val)...) body...).
          // The preprocessor normally expands this to nested `&let` forms, but intercept here
          // as a fallback for cases where the macro expansion hasn't occurred.
          "let" if !args_list.is_empty() => return emit_let_multi(ctx, &args_list),
          // `filter-map-kv xs f` — consume typed :keep/:drop decisions.
          "filter-map-kv" if args_list.len() == 2 => return emit_filter_map_kv(ctx, &args_list),
          "try-parse-json" if args_list.len() == 1 => return edn_parse::emit_try_parse_json(ctx, &args_list),
          "json:parse" if args_list.len() == 1 => return edn_parse::emit_try_parse_json_value(ctx, &args_list),
          "nil->option" if args_list.len() == 1 => {
            if let Some(lowered) = lower_nil_to_option_target(ctx, &args_list[0])? {
              return emit_expr(ctx, &lowered);
            }
          }
          // `'` — list literal constructor (calcit.core/'), same as ([] a b c).
          "'" => return emit_list_new(ctx, &args_list),
          _ => {}
        }
      }
      // Try qualified "ns/def" first, then bare "def" as fallback
      let qualified = format!("{}/{}", import.ns, import.def);
      if let Some(Calcit::Proc(proc)) = ctx.value_imports.get(&qualified).cloned() {
        return emit_proc_call(ctx, &proc, &args_list);
      }
      if !ctx.fn_index.contains_key(&qualified)
        && (ctx.value_imports.contains_key(&qualified) || ctx.atom_globals.contains_key(&qualified))
      {
        return closure::emit_closure_call_expr(ctx, |ctx| emit_expr(ctx, head), &args_list);
      }
      if emit_specialized_static_call(ctx, &qualified, &args_list)? {
        return Ok(());
      }
      let fn_idx = ctx
        .fn_index
        .get(&qualified)
        .or_else(|| ctx.fn_index.get(import.def.as_ref()))
        .ok_or_else(|| format!("unknown function: {qualified}"))?;
      let fn_idx = *fn_idx;
      let target_arity = ctx
        .fn_arity
        .get(&qualified)
        .or_else(|| ctx.fn_arity.get(import.def.as_ref()))
        .copied()
        .unwrap_or(args_list.len() as u32);
      let rest_fixed = ctx
        .fn_has_rest
        .get(&qualified)
        .or_else(|| ctx.fn_has_rest.get(import.def.as_ref()))
        .copied();
      emit_direct_fn_call(ctx, fn_idx, target_arity, rest_fixed, &args_list, NativeValRepr::F64)
    }
    Calcit::Symbol { sym, info, .. } => {
      let name = sym.as_ref();
      let qualified = format!("{}/{}", info.at_ns, name);
      // IO functions return the backend's Unit representation after logging.
      if matches!(name, "println" | "eprintln" | "echo") {
        if ctx.target == WasmTarget::Wasi && ctx.boundary == WasmBoundary::Component {
          return emit_wasi_component_print(ctx, name, &args_list);
        }
        if ctx.target == WasmTarget::Wasi {
          return emit_wasi_print(ctx, name, &args_list);
        }
        return emit_core_print(ctx, name, &args_list);
      }
      if let Some(proc) = CalcitProc::parse_source_proc(name) {
        return emit_proc_call(ctx, &proc, &args_list);
      }
      // HOF interceptors — Symbol-head calls appear when preprocessor doesn't resolve
      // intra-namespace references to Import nodes (e.g. calcit.core internal calls).
      match name {
        "map" if args_list.len() == 2 => return emit_map(ctx, &args_list),
        "filter" | "&list:filter" | "&set:filter" if args_list.len() == 2 => return emit_filter(ctx, &args_list),
        "filter-not" if args_list.len() == 2 => return emit_filter_not(ctx, &args_list),
        "each" if args_list.len() == 2 => return emit_each(ctx, &args_list),
        "any?" if args_list.len() == 2 => return emit_any(ctx, &args_list),
        "every?" if args_list.len() == 2 => return emit_every(ctx, &args_list),
        "find" if args_list.len() == 2 => return emit_find(ctx, &args_list),
        "find-index" if args_list.len() == 2 => return emit_find_index(ctx, &args_list),
        "map-indexed" if args_list.len() == 2 => return emit_map_indexed(ctx, &args_list),
        "mapcat" if args_list.len() == 2 => return emit_mapcat(ctx, &args_list),
        "fold" | "reduce" if args_list.len() == 3 => return emit_foldl(ctx, &args_list),
        "update" if args_list.len() == 3 => return emit_update(ctx, &args_list),
        "filter-map-kv" if args_list.len() == 2 => return emit_filter_map_kv(ctx, &args_list),
        "="
          if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
            && !ctx.lambda_locals.contains_key(name)
            && !ctx.locals.contains_key(name) =>
        {
          return emit_variadic_equals(ctx, &args_list);
        }
        "not="
          if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
            && !ctx.lambda_locals.contains_key(name)
            && !ctx.locals.contains_key(name) =>
        {
          return emit_not_equals(ctx, &args_list);
        }
        "exclude"
          if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
            && !ctx.lambda_locals.contains_key(name)
            && !ctx.locals.contains_key(name) =>
        {
          return emit_set_op_variadic(ctx, &args_list, SetOpKind::Exclude);
        }
        "pairs-map"
          if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
            && !ctx.lambda_locals.contains_key(name)
            && !ctx.locals.contains_key(name) =>
        {
          return emit_pairs_map(ctx, &args_list);
        }
        "merge"
          if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
            && !ctx.lambda_locals.contains_key(name)
            && !ctx.locals.contains_key(name) =>
        {
          return emit_map_merge_variadic(ctx, &args_list);
        }
        "try-parse-json"
          if args_list.len() == 1
            && info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
            && !ctx.lambda_locals.contains_key(name)
            && !ctx.locals.contains_key(name) =>
        {
          return edn_parse::emit_try_parse_json(ctx, &args_list);
        }
        "json:parse"
          if args_list.len() == 1
            && info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
            && !ctx.lambda_locals.contains_key(name)
            && !ctx.locals.contains_key(name) =>
        {
          return edn_parse::emit_try_parse_json_value(ctx, &args_list);
        }
        "nil->option"
          if args_list.len() == 1
            && info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
            && !ctx.lambda_locals.contains_key(name)
            && !ctx.locals.contains_key(name) =>
        {
          if let Some(lowered) = lower_nil_to_option_target(ctx, &args_list[0])? {
            return emit_expr(ctx, &lowered);
          }
        }
        _ => {}
      }
      // Check if this symbol refers to an inline lambda, local closure, or self-recursive closure in scope.
      if let Some(closure) = ctx.lambda_locals.get(name).cloned()
        && !closure::inline_closure_requires_materialization(&closure)
      {
        return emit_inline_closure_call(ctx, &closure, &args_list, None);
      }
      if let Some(&local_idx) = ctx.locals.get(name) {
        return closure::emit_closure_call_expr(
          ctx,
          |ctx| {
            ctx.emit_local_as_f64(local_idx);
            Ok(())
          },
          &args_list,
        );
      }
      if let Some((ref self_name, body_fn_idx, ref shape)) = ctx.self_closure.clone()
        && self_name == name
      {
        let arg_types = ctx.self_closure_arg_types.clone();
        return closure::emit_self_closure_call(ctx, body_fn_idx, shape, &arg_types, &args_list);
      }
      if let Some(Calcit::Proc(proc)) = ctx.value_imports.get(&qualified).cloned() {
        return emit_proc_call(ctx, &proc, &args_list);
      }
      let target_name = if ctx.fn_index.contains_key(&qualified) {
        qualified.as_str()
      } else {
        name
      };
      if emit_specialized_static_call(ctx, target_name, &args_list)? {
        return Ok(());
      }
      let fn_idx = *ctx
        .fn_index
        .get(target_name)
        .ok_or_else(|| format!("unknown function symbol in direct call: {sym:?}"))?;
      let target_arity = ctx.fn_arity.get(target_name).copied().unwrap_or(args_list.len() as u32);
      let rest_fixed = ctx.fn_has_rest.get(target_name).copied();
      emit_direct_fn_call(ctx, fn_idx, target_arity, rest_fixed, &args_list, NativeValRepr::F64)
    }
    Calcit::Registered(name) => {
      // Registered procs (eprintln, println, echo, etc.)
      let name = name.as_ref();
      if matches!(name, "println" | "eprintln" | "echo") {
        if ctx.target == WasmTarget::Wasi && ctx.boundary == WasmBoundary::Component {
          return emit_wasi_component_print(ctx, name, &args_list);
        }
        if ctx.target == WasmTarget::Wasi {
          return emit_wasi_print(ctx, name, &args_list);
        }
        return emit_core_print(ctx, name, &args_list);
      }
      Err(format!("E_WASM_UNSUPPORTED: unsupported registered proc in WASM: {name}"))
    }
    Calcit::Fn { info, .. } => {
      let Some(def_ref) = info.def_ref.as_ref() else {
        return closure::emit_closure_call_expr(ctx, |ctx| closure::emit_fn_value(ctx, info, head), &args_list);
      };
      // Apply HOF interceptors for calcit.core functions referenced as Fn values
      // (same logic as the Import arm, but using def_ref for the name lookup).
      if def_ref.def_ns.as_ref() == "calcit.core" {
        match def_ref.def_name.as_ref() {
          "map" if args_list.len() == 2 => return emit_map(ctx, &args_list),
          "filter" | "&list:filter" | "&set:filter" if args_list.len() == 2 => return emit_filter(ctx, &args_list),
          "filter-not" if args_list.len() == 2 => return emit_filter_not(ctx, &args_list),
          "each" if args_list.len() == 2 => return emit_each(ctx, &args_list),
          "any?" if args_list.len() == 2 => return emit_any(ctx, &args_list),
          "every?" if args_list.len() == 2 => return emit_every(ctx, &args_list),
          "find" if args_list.len() == 2 => return emit_find(ctx, &args_list),
          "find-index" if args_list.len() == 2 => return emit_find_index(ctx, &args_list),
          "map-indexed" if args_list.len() == 2 => return emit_map_indexed(ctx, &args_list),
          "mapcat" if args_list.len() == 2 => return emit_mapcat(ctx, &args_list),
          "fold" | "reduce" if args_list.len() == 3 => return emit_foldl(ctx, &args_list),
          "update" if args_list.len() == 3 => return emit_update(ctx, &args_list),
          "filter-map-kv" if args_list.len() == 2 => return emit_filter_map_kv(ctx, &args_list),
          _ => {}
        }
      }
      let qualified = format!("{}/{}", def_ref.def_ns, def_ref.def_name);
      if emit_specialized_static_call(ctx, &qualified, &args_list)? {
        return Ok(());
      }
      let fn_idx = ctx
        .fn_index
        .get(&qualified)
        .or_else(|| ctx.fn_index.get(def_ref.def_name.as_ref()))
        .copied()
        .ok_or_else(|| format!("unknown function literal target in WASM: {qualified}"))?;
      let target_arity = ctx
        .fn_arity
        .get(&qualified)
        .or_else(|| ctx.fn_arity.get(def_ref.def_name.as_ref()))
        .copied()
        .unwrap_or(args_list.len() as u32);
      let rest_fixed = ctx
        .fn_has_rest
        .get(&qualified)
        .or_else(|| ctx.fn_has_rest.get(def_ref.def_name.as_ref()))
        .copied();
      emit_direct_fn_call(ctx, fn_idx, target_arity, rest_fixed, &args_list, NativeValRepr::F64)
    }
    // Inline IIFE: call head is `(defn name (params...) body...)`
    // Generated by `apply-args` and similar macros for TCO-friendly recursive loops.
    Calcit::List(iife_items) if matches!(iife_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
      let params = match iife_items.get(2) {
        Some(Calcit::List(param_list)) => param_list
          .iter()
          .filter_map(|p| match p {
            Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } if !matches!(sym.as_ref(), "&" | "?") => {
              Some(sym.as_ref().to_owned())
            }
            _ => None,
          })
          .collect::<Vec<_>>(),
        other => return Err(format!("IIFE defn: params list expected, got: {other:?}")),
      };
      let body: Vec<Calcit> = iife_items.iter().skip(3).cloned().collect();
      let shape = inline_lambda_shape(head);
      if let Some((required, false)) = shape
        && required == params.len()
      {
        let option_types = inline_option_types(ctx, head, params.len(), (required, false));
        return emit_inline_iife(ctx, &params, &body, &args_list, None, &option_types);
      }
      // `&` / `?` parameters bind like native. With `recur`, the loop lowering
      // rebinds them by the same rules (#1972); otherwise the inline closure
      // path also specializes closure arguments.
      if body.iter().any(check_uses_recur) {
        return match shape {
          Some(shape) => emit_inline_iife(ctx, &params, &body, &args_list, Some(shape), &[]),
          None => {
            ctx.emit(Instruction::Unreachable);
            Ok(())
          }
        };
      }
      match capture_inline_closure(ctx, head) {
        Some(closure) => emit_inline_closure_call(ctx, &closure, &args_list, None),
        None => {
          ctx.emit(Instruction::Unreachable);
          Ok(())
        }
      }
    }
    Calcit::List(_)
      if resolve_inline_closure(ctx, head)
        .as_ref()
        .is_some_and(|c| !closure::inline_closure_requires_materialization(c)) =>
    {
      let closure = resolve_inline_closure(ctx, head).expect("checked inline closure head");
      emit_inline_closure_call(ctx, &closure, &args_list, None)
    }
    // Dynamic call via a local variable holding a closure pointer (f64).
    Calcit::Local(local) => {
      let local_name = local.sym.as_ref().to_string();
      // If this local is an inline lambda, inline the call directly.
      if let Some(closure) = ctx.lambda_locals.get(&local_name).cloned()
        && !closure::inline_closure_requires_materialization(&closure)
      {
        return emit_inline_closure_call(ctx, &closure, &args_list, None);
      }
      if let Some(&local_idx) = ctx.locals.get(&local_name) {
        return closure::emit_closure_call_expr(
          ctx,
          |ctx| {
            ctx.emit_local_as_f64(local_idx);
            Ok(())
          },
          &args_list,
        );
      }
      if let Some((ref self_name, body_fn_idx, ref shape)) = ctx.self_closure.clone()
        && self_name == &local_name
      {
        let arg_types = ctx.self_closure_arg_types.clone();
        return closure::emit_self_closure_call(ctx, body_fn_idx, shape, &arg_types, &args_list);
      }
      Err(format!("undefined local used as function: {}", local.sym))
    }
    Calcit::List(_) => closure::emit_closure_call_expr(ctx, |ctx| emit_expr(ctx, head), &args_list),
    _ => Err(format!("E_WASM_UNSUPPORTED: unsupported call head in WASM: {head}")),
  }
}

fn emit_call_spread(ctx: &mut WasmGenCtx, args_list: &[Calcit]) -> Result<(), String> {
  if args_list.is_empty() {
    return Err("&call-spread expects at least a callee".into());
  }

  let head = &args_list[0];
  let call_args = &args_list[1..];
  // A known target and literal spreads carry ordinary-call evidence. Reuse
  // specialization (for example Map `.merge`), while retaining the ABI guard
  // below for unknown function-table targets whose Fn type does not prove arity.
  if let Some(definition) = resolve_known_function_value(ctx, head) {
    if definition.ns.as_ref() == "calcit.core"
      && definition.def.as_ref() == "dissoc"
      && call_args.len() >= 2
      && !matches!(call_args.first(), Some(Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
      && infer_wasm_static_type(ctx, &call_args[0]).is_some_and(|ty| {
        matches!(
          CalcitTypeAnnotation::expand_schema_alias(&ty).as_ref(),
          CalcitTypeAnnotation::Map(_, _)
        )
      })
    {
      return emit_map_dissoc(ctx, call_args);
    }
    let mut expanded = vec![head.clone()];
    let mut runtime_spreads = vec![];
    expand_literal_spread_args("call", call_args, &mut expanded, &mut runtime_spreads)?;
    if runtime_spreads.is_empty() {
      let qualified = format!("{}/{}", definition.ns, definition.def);
      reject_nil_specialized_spread_call(ctx, &qualified, definition.def.as_ref())?;
      reject_trait_specialized_spread_call(ctx, &qualified, definition.def.as_ref())?;
      let rest = ctx
        .fn_has_rest
        .get(&qualified)
        .or_else(|| ctx.fn_has_rest.get(definition.def.as_ref()));
      if rest.is_none()
        && let Some(arity) = ctx.fn_arity.get(&qualified).or_else(|| ctx.fn_arity.get(definition.def.as_ref()))
        && expanded.len() - 1 > *arity as usize
      {
        return Err(format!(
          "E_WASM_CALL_SPECIALIZATION: `{qualified}` expects at most {arity} args, got {}",
          expanded.len() - 1
        ));
      }
      return emit_call_expr(ctx, &calcit_core::calcit::CalcitList::from(expanded.as_slice()));
    }
  }
  if (matches!(head, Calcit::Local(_)) || matches!(head, Calcit::Symbol { sym, .. } if ctx.locals.contains_key(sym.as_ref())))
    && let Some(definition) = resolve_known_function_value(ctx, head)
  {
    let mut call = vec![Calcit::Import(definition)];
    call.extend_from_slice(call_args);
    return emit_call_spread(ctx, &call);
  }

  match head {
    Calcit::Import(import) => {
      let qualified = format!("{}/{}", import.ns, import.def);
      reject_nil_specialized_spread_call(ctx, &qualified, import.def.as_ref())?;
      reject_trait_specialized_spread_call(ctx, &qualified, import.def.as_ref())?;
      let fn_idx = ctx
        .fn_index
        .get(&qualified)
        .or_else(|| ctx.fn_index.get(import.def.as_ref()))
        .copied()
        .ok_or_else(|| format!("unknown function: {qualified}"))?;
      let target_arity = ctx
        .fn_arity
        .get(&qualified)
        .or_else(|| ctx.fn_arity.get(import.def.as_ref()))
        .copied()
        .unwrap_or(call_args.len() as u32);
      let rest_fixed = ctx
        .fn_has_rest
        .get(&qualified)
        .or_else(|| ctx.fn_has_rest.get(import.def.as_ref()))
        .copied();
      emit_call_spread_args(ctx, call_args, target_arity, rest_fixed)?;
      emit_call_fn_with_f64_stack_args(ctx, fn_idx, target_arity);
      Ok(())
    }
    Calcit::Symbol { sym, .. } => {
      let name = sym.as_ref();
      reject_nil_specialized_spread_call(ctx, name, name)?;
      reject_trait_specialized_spread_call(ctx, name, name)?;
      let fn_idx = *ctx
        .fn_index
        .get(name)
        .ok_or_else(|| format!("unknown function symbol in spread call: {sym:?}"))?;
      let target_arity = ctx.fn_arity.get(name).copied().unwrap_or(call_args.len() as u32);
      let rest_fixed = ctx.fn_has_rest.get(name).copied();
      emit_call_spread_args(ctx, call_args, target_arity, rest_fixed)?;
      emit_call_fn_with_f64_stack_args(ctx, fn_idx, target_arity);
      Ok(())
    }
    Calcit::Fn { info, .. } => {
      let Some(def_ref) = info.def_ref.as_ref() else {
        let mut expanded = Vec::new();
        let mut runtime_spreads = Vec::new();
        expand_literal_spread_args("call", call_args, &mut expanded, &mut runtime_spreads)?;
        if runtime_spreads.is_empty() {
          return closure::emit_closure_call_expr(ctx, |ctx| closure::emit_fn_value(ctx, info, head), &expanded);
        }
        return Err("E_WASM_UNSUPPORTED: unsupported runtime spread call on anonymous function in WASM".into());
      };
      let qualified = format!("{}/{}", def_ref.def_ns, def_ref.def_name);
      reject_nil_specialized_spread_call(ctx, &qualified, def_ref.def_name.as_ref())?;
      reject_trait_specialized_spread_call(ctx, &qualified, def_ref.def_name.as_ref())?;
      let fn_idx = ctx
        .fn_index
        .get(&qualified)
        .or_else(|| ctx.fn_index.get(def_ref.def_name.as_ref()))
        .copied()
        .ok_or_else(|| format!("unknown function literal target in WASM: {qualified}"))?;
      let target_arity = ctx
        .fn_arity
        .get(&qualified)
        .or_else(|| ctx.fn_arity.get(def_ref.def_name.as_ref()))
        .copied()
        .unwrap_or(call_args.len() as u32);
      let rest_fixed = ctx
        .fn_has_rest
        .get(&qualified)
        .or_else(|| ctx.fn_has_rest.get(def_ref.def_name.as_ref()))
        .copied();
      emit_call_spread_args(ctx, call_args, target_arity, rest_fixed)?;
      emit_call_fn_with_f64_stack_args(ctx, fn_idx, target_arity);
      Ok(())
    }
    Calcit::Proc(proc) => {
      if matches!(proc, CalcitProc::Recur | CalcitProc::NativeListDissoc | CalcitProc::NativeMapDissoc) {
        // These procs handle ArgSpread markers themselves — pass call_args raw.
        emit_proc_call(ctx, proc, call_args)
      } else {
        // A proc used as the spread callee — just emit a regular proc call with spread args
        emit_call_spread_args_as_regular(ctx, proc, call_args)
      }
    }
    // Method spread call: e.g. `(.dissoc x & args)` — emit unreachable trap.
    // In practice reached only for struct/enum methods not yet implemented in WASM.
    // List/map cases are handled via their native procs before this point.
    Calcit::Method(_name, MethodKind::Invoke(_)) => {
      ctx.emit(Instruction::Unreachable);
      Ok(())
    }
    // Dynamic spread call via a local holding a function value. It lowers as an
    // ordinary call only when every spread is a `([] ...)` literal and the local
    // is an inline lambda accepting the expanded argument count; the ordinary
    // call binds `?` / `&` parameters like native. A function-table-backed local
    // traps: its declared Fn type does not prove a fixed arity (a rest-parameter
    // function satisfies a fixed Fn type), and a runtime spread has no static
    // length (#1964).
    Calcit::Local(local) => {
      let mut plain = vec![head.clone()];
      let mut runtime_spreads = vec![];
      expand_literal_spread_args(&local.sym, call_args, &mut plain, &mut runtime_spreads)?;
      let arg_count = plain.len() - 1;
      let accepting_inline_lambda = ctx
        .lambda_locals
        .get(local.sym.as_ref())
        .is_some_and(|closure| closure.accepts(arg_count));
      if runtime_spreads.is_empty() && accepting_inline_lambda {
        return emit_call_expr(ctx, &calcit_core::calcit::CalcitList::from(&plain[..]));
      }
      ctx.emit(Instruction::Unreachable);
      Ok(())
    }
    _ => Err(format!("E_WASM_UNSUPPORTED: unsupported call head in WASM: {head}")),
  }
}

/// For proc callees in spread calls such as `(proc a & xs b & ys)`.
///
/// A spread list is never dropped. Every `([] ...)` literal after `&` is
/// inlined as ordinary arguments, matching native argument expansion, so any
/// number of literal spreads may appear at any position. A runtime spread has
/// no static length: `&list:concat a ... & xs` lowers it directly, and every
/// other proc is rejected because WASM proc calls need a fixed arity.
fn emit_call_spread_args_as_regular(ctx: &mut WasmGenCtx, proc: &CalcitProc, call_args: &[Calcit]) -> Result<(), String> {
  let mut plain: Vec<Calcit> = Vec::with_capacity(call_args.len());
  let mut runtime_spreads: Vec<(usize, Calcit)> = vec![];
  expand_literal_spread_args(proc.as_ref(), call_args, &mut plain, &mut runtime_spreads)?;
  match runtime_spreads.as_slice() {
    [] => emit_proc_call(ctx, proc, &plain),
    [(pos, spread)] if matches!(proc, CalcitProc::NativeListConcat) && *pos == plain.len() => {
      emit_list_concat_spread(ctx, &plain, spread)
    }
    _ => Err(format!(
      "E_WASM_CALL_SPECIALIZATION: WASM cannot spread a runtime list into proc `{proc}`; pass arguments explicitly or use a literal list"
    )),
  }
}

/// Splits spread-call arguments into ordinary arguments and runtime spreads.
///
/// Items of `([] ...)` literals after `&` are spliced in place (recursively, so
/// a literal that itself contains `&` keeps its inner spreads). Each runtime
/// spread is recorded with its index in `plain` at that point.
fn expand_literal_spread_args(
  callee: &str,
  args: &[Calcit],
  plain: &mut Vec<Calcit>,
  runtime_spreads: &mut Vec<(usize, Calcit)>,
) -> Result<(), String> {
  let mut iter = args.iter();
  while let Some(arg) = iter.next() {
    if !matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      plain.push(arg.clone());
      continue;
    }
    let spread = match iter.next() {
      Some(Calcit::Syntax(CalcitSyntax::ArgSpread, _)) | None => {
        return Err(format!(
          "E_WASM_CALL_SPECIALIZATION: spread call to `{callee}` expects a list after `&`"
        ));
      }
      Some(spread) => spread,
    };
    match list_literal_items(spread) {
      Some(items) => expand_literal_spread_args(callee, &items, plain, runtime_spreads)?,
      None => runtime_spreads.push((plain.len(), spread.clone())),
    }
  }
  Ok(())
}

/// Items of a `([] a b ...)` list literal, which may still contain `&` markers.
///
/// Preprocessing rewrites a literal with its own spread, `([] a & ys)`, into
/// `(&call-spread [] a & ys)`, so both forms are recognized.
fn list_literal_items(expr: &Calcit) -> Option<Vec<Calcit>> {
  let Calcit::List(xs) = expr else {
    return None;
  };
  let items = xs.to_vec();
  match items.as_slice() {
    [Calcit::Proc(CalcitProc::List), rest @ ..] => Some(rest.to_vec()),
    [
      Calcit::Syntax(CalcitSyntax::CallSpread, _),
      Calcit::Proc(CalcitProc::List),
      rest @ ..,
    ] => Some(rest.to_vec()),
    _ => None,
  }
}

fn emit_packed_spread_args_list(ctx: &mut WasmGenCtx, tail_args: &[Calcit]) -> Result<u32, String> {
  let mut acc_i32: Option<u32> = None;
  let mut run_locals: Vec<u32> = Vec::new();
  let mut run_kind = ContainerSlotKind::EmptyUntyped;
  let flush_run = |ctx: &mut WasmGenCtx, run_locals: &mut Vec<u32>, run_kind: &mut ContainerSlotKind, acc_i32: &mut Option<u32>| {
    if run_locals.is_empty() {
      return;
    }
    let seg_f64 = emit_list_from_locals_typed(ctx, run_locals, *run_kind);
    run_locals.clear();
    *run_kind = ContainerSlotKind::EmptyUntyped;
    let seg_i32 = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(seg_f64));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(seg_i32));
    *acc_i32 = Some(match *acc_i32 {
      Some(prev) => emit_list_concat_two_i32(ctx, prev, seg_i32),
      None => seg_i32,
    });
  };

  let mut iter = tail_args.iter();
  while let Some(arg) = iter.next() {
    if matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      flush_run(ctx, &mut run_locals, &mut run_kind, &mut acc_i32);
      let spread_expr = iter
        .next()
        .filter(|item| !matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
        .ok_or("&call-spread missing spread list expression")?;
      let spread_i32 = emit_ptr_to_i32(ctx, spread_expr)?;
      acc_i32 = Some(match acc_i32 {
        Some(prev) => emit_list_concat_two_i32(ctx, prev, spread_i32),
        None => spread_i32,
      });
    } else {
      run_kind = run_kind.join(ContainerSlotKind::infer_expr_slot_kind(ctx, arg));
      let local = ctx.alloc_local();
      emit_expr(ctx, arg)?;
      ctx.emit(Instruction::LocalSet(local));
      run_locals.push(local);
    }
  }
  flush_run(ctx, &mut run_locals, &mut run_kind, &mut acc_i32);
  acc_i32.ok_or_else(|| "&call-spread missing spread list expression".into())
}

fn emit_call_spread_args(ctx: &mut WasmGenCtx, call_args: &[Calcit], target_arity: u32, rest_fixed: Option<u32>) -> Result<(), String> {
  let Some(fixed) = rest_fixed else {
    return Err("&call-spread in WASM currently requires the target function to accept rest args".into());
  };
  let fixed = fixed as usize;

  // Locate the first ArgSpread marker (if any) to split leading explicit args from the spread tail.
  let spread_pos = call_args
    .iter()
    .position(|a| matches!(a, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));

  let (explicit_args, tail_args): (&[Calcit], &[Calcit]) = if let Some(pos) = spread_pos {
    let prefix_fixed = fixed.min(pos);
    (&call_args[..prefix_fixed], &call_args[prefix_fixed..])
  } else if call_args.len() == fixed + 1 {
    // Old-style: no ArgSpread marker; last arg is the rest list.
    (&call_args[..fixed], &call_args[fixed..])
  } else {
    return Err(format!(
      "&call-spread in WASM expects {} fixed args plus `& spread-list`, got {} args",
      fixed,
      call_args.len()
    ));
  };

  let n_explicit = explicit_args.len();
  let n_from_spread = fixed.saturating_sub(n_explicit);

  // Emit leading explicit fixed args.
  for arg in explicit_args {
    emit_expr(ctx, arg)?;
  }

  if spread_pos.is_none() {
    // Old-style single rest list expression at `tail_args[0]`.
    emit_expr(ctx, &tail_args[0])?;
  } else if n_from_spread == 0 && tail_args.len() == 2 && matches!(tail_args[0], Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
    // Fast path: all fixed params already emitted and a single `& spread_list` is the entire rest arg.
    let spread_list_expr = &tail_args[1];
    if matches!(spread_list_expr, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      return Err("&call-spread missing spread list expression".into());
    }
    emit_expr(ctx, spread_list_expr)?;
  } else {
    let combined_i32 = emit_packed_spread_args_list(ctx, tail_args)?;
    if n_from_spread == 0 {
      ctx.ptr_to_f64(combined_i32);
    } else {
      let combined_count = emit_load_container_count_i32(ctx, combined_i32);
      ctx.emit(Instruction::LocalGet(combined_count));
      ctx.emit(Instruction::I32Const(n_from_spread as i32));
      ctx.emit(Instruction::I32LtU);
      ctx.begin_block_if();
      ctx.emit(Instruction::Unreachable);
      ctx.emit(Instruction::End);

      // Extract each required fixed param: list[i] = combined_i32[(1+i)*8]
      for i in 0..n_from_spread {
        ctx.emit(Instruction::LocalGet(combined_i32));
        ctx.emit(Instruction::I32Const(((1 + i) * 8) as i32));
        ctx.emit(Instruction::I32Add);
        ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
      }

      // Emit the rest arg = list_slice(combined, n_from_spread).
      emit_list_slice_from_i32_local(ctx, combined_i32, n_from_spread)?;
    }
  }

  let emitted_args = fixed + 1;
  for _ in emitted_args..(target_arity as usize) {
    ctx.emit(f64_const(0.0));
  }

  Ok(())
}

/// Emit a new list containing `src_i32[from_idx..]`.
/// `src_i32` is a WASM local holding the I32 pointer to the source list.
/// Leaves an f64 pointer to the new slice list on the stack.
fn emit_list_slice_from_i32_local(ctx: &mut WasmGenCtx, src_i32: u32, from_idx: usize) -> Result<(), String> {
  // old_count = load count field (`u32 @ 0`), preserve `elem_kind` (`u32 @ 4`).
  let old_count = emit_load_container_count_i32(ctx, src_i32);
  let elem_kind = emit_load_container_kind_i32(ctx, src_i32);

  let new_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(old_count));
  ctx.emit(Instruction::I32Const(from_idx as i32));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(new_count));

  let dst = emit_alloc_typed_list_dyn(ctx, new_count, elem_kind);

  // src_base = src_i32 + 8 + from_idx*8
  let src_base = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src_i32));
  ctx.emit(Instruction::I32Const((8 + from_idx * 8) as i32));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(src_base));

  let dst_base = emit_addr_offset(ctx, dst, 8);
  emit_copy_f64_loop(ctx, dst_base, src_base, new_count);

  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Both ordinary and explicit-origin dispatch use the actual selected callable.
fn emit_resolved_method_call(ctx: &mut WasmGenCtx, callable: Calcit, args: &[Calcit]) -> Result<(), String> {
  match &callable {
    Calcit::Import(import) if import.ns.as_ref() == "calcit.core" => {
      let qualified = format!("calcit.core/{}", import.def);
      if try_emit_direct_niche_option_call(ctx, &qualified, args, NativeValRepr::F64)? {
        return Ok(());
      }
    }
    Calcit::Fn { info, .. } => {
      if let Some(def_ref) = &info.def_ref
        && def_ref.def_ns.as_ref() == "calcit.core"
      {
        let qualified = format!("calcit.core/{}", def_ref.def_name);
        if try_emit_direct_niche_option_call(ctx, &qualified, args, NativeValRepr::F64)? {
          return Ok(());
        }
      }
    }
    _ => {}
  }
  if let Calcit::Fn { id, info } = &callable
    && info.scope.is_empty()
    && resolve_known_function_value(ctx, &callable).is_none()
    && let Some(closure) = capture_inline_closure(ctx, &callable)
  {
    let closure = InlineClosure {
      captured_locals: HashMap::new(),
      captured_local_types: HashMap::new(),
      captured_closures: HashMap::new(),
      ..(*closure).clone()
    };
    return emit_inline_closure_call(ctx, &closure, args, Some(&format!("method:{id}")));
  }
  let mut direct = vec![callable];
  direct.extend(args.iter().cloned());
  let Calcit::List(items) = Calcit::from(direct) else {
    unreachable!("selected method call is nonempty")
  };
  emit_call_expr(ctx, &items)
}

/// Emit an `i32` (`1` or `0`) on the WASM stack testing whether `recv_local` matches `type_tag`.
fn emit_union_heap_tag_match_i32(ctx: &mut WasmGenCtx, recv_local: u32, type_tag: &str) -> Result<(), String> {
  let expected_tag_id = *ctx
    .tag_index
    .get(type_tag)
    .ok_or_else(|| format!("missing WASM union member type tag `{type_tag}`"))? as i32;
  let is_heap = equality::emit_is_heap_value(ctx, recv_local);
  ctx.emit(Instruction::LocalGet(is_heap));
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::LocalGet(recv_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Const(4));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::I32Const(expected_tag_id));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::End);
  Ok(())
}

/// Emit an `i32` (`1` or `0`) testing whether `recv_local` matches a heap-allocated closed union member.
fn emit_union_heap_member_check_i32(
  ctx: &mut WasmGenCtx,
  recv_local: u32,
  member: &calcit_core::calcit::union_def::UnionMember,
) -> Result<(), String> {
  use calcit_core::calcit::union_def::UnionMemberKind;

  match &member.kind {
    UnionMemberKind::String => {
      let is_str = emit_is_string(ctx, recv_local)?;
      ctx.emit(Instruction::LocalGet(is_str));
      Ok(())
    }
    UnionMemberKind::List => emit_union_heap_tag_match_i32(ctx, recv_local, "list"),
    UnionMemberKind::Map => emit_union_heap_tag_match_i32(ctx, recv_local, "map"),
    UnionMemberKind::Set => emit_union_heap_tag_match_i32(ctx, recv_local, "set"),
    UnionMemberKind::Fn => emit_union_heap_tag_match_i32(ctx, recv_local, "closure"),
    UnionMemberKind::Struct(_) => {
      let struct_def = member
        .annotation
        .resolve_to_struct()
        .ok_or_else(|| "E_WASM_TRAIT_TYPE_EVIDENCE: union Struct member lost its Struct definition".to_owned())?;
      let layout_id = ctx.struct_layouts.id(&struct_def)? as i32;
      let struct_tag_id = *ctx
        .tag_index
        .get("struct")
        .ok_or_else(|| "missing WASM struct type tag".to_owned())? as i32;
      let is_heap = equality::emit_is_heap_value(ctx, recv_local);
      let ptr = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(is_heap));
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      ctx.emit(Instruction::LocalGet(recv_local));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalTee(ptr));
      ctx.emit(Instruction::I32Const(4));
      ctx.emit(Instruction::I32Sub);
      ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
      ctx.emit(Instruction::I32Const(struct_tag_id));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
      ctx.emit(Instruction::I32Const(layout_id));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::End);
      Ok(())
    }
    UnionMemberKind::Enum(_) => {
      let enum_def = member
        .annotation
        .resolve_to_enum()
        .ok_or_else(|| "E_WASM_TRAIT_TYPE_EVIDENCE: union Enum member lost its Enum definition".to_owned())?;
      let enum_tag_id = *ctx.tag_index.get("enum").ok_or_else(|| "missing WASM enum type tag".to_owned())? as i32;
      let variant_ids = enum_def
        .variants()
        .iter()
        .filter_map(|variant| ctx.tag_index.get(variant.tag.ref_str()).map(|&id| id as i32))
        .collect::<Vec<_>>();
      let is_heap = equality::emit_is_heap_value(ctx, recv_local);
      let ptr = ctx.alloc_local_typed(ValType::I32);
      let variant_tag = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(is_heap));
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      ctx.emit(Instruction::LocalGet(recv_local));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalTee(ptr));
      ctx.emit(Instruction::I32Const(4));
      ctx.emit(Instruction::I32Sub);
      ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
      ctx.emit(Instruction::I32Const(enum_tag_id));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      if variant_ids.is_empty() {
        ctx.emit(Instruction::I32Const(0));
      } else {
        ctx.emit(Instruction::LocalGet(ptr));
        ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
        ctx.emit(Instruction::LocalSet(variant_tag));
        for (idx, tid) in variant_ids.iter().enumerate() {
          ctx.emit(Instruction::LocalGet(variant_tag));
          ctx.emit(Instruction::I32Const(*tid));
          ctx.emit(Instruction::I32Eq);
          if idx > 0 {
            ctx.emit(Instruction::I32Or);
          }
        }
      }
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::End);
      Ok(())
    }
    other => Err(format!(
      "E_WASM_TRAIT_TYPE_EVIDENCE: union member `{}` cannot be dispatched in WASM",
      other.describe()
    )),
  }
}

/// Dispatch a static trait call or method invocation across a closed `defunion`.
fn emit_closed_union_dispatch(
  ctx: &mut WasmGenCtx,
  union_def: &calcit_core::calcit::CalcitUnionDef,
  trait_expr_opt: Option<&Calcit>,
  method_name: &str,
  args: &[Calcit],
  file_ns: &str,
) -> Result<(), String> {
  use calcit_core::calcit::union_def::UnionMemberKind;

  let Some(receiver_expr) = args.first() else {
    return Err("E_WASM_TRAIT_TYPE_EVIDENCE: union dispatch requires a receiver argument".to_owned());
  };
  let members = union_def
    .checked_members()
    .map_err(|err| format!("E_WASM_TRAIT_TYPE_EVIDENCE: {err}"))?;
  if members.is_empty() {
    return Err("E_WASM_TRAIT_TYPE_EVIDENCE: closed-union dispatch requires non-empty union members".to_owned());
  }

  let mut scalar_kinds = HashSet::new();
  let mut enum_variant_owners: HashMap<String, usize> = HashMap::new();
  let mut heap_branches = Vec::new();
  let mut scalar_branch = None;

  for (idx, member) in members.into_iter().enumerate() {
    let is_scalar = match &member.kind {
      UnionMemberKind::Bool => {
        scalar_kinds.insert("bool");
        true
      }
      UnionMemberKind::Number => {
        scalar_kinds.insert("number");
        true
      }
      UnionMemberKind::Tag => {
        scalar_kinds.insert("tag");
        true
      }
      UnionMemberKind::Symbol
      | UnionMemberKind::Ref
      | UnionMemberKind::Buffer
      | UnionMemberKind::CirruQuote
      | UnionMemberKind::ExternalObject
      | UnionMemberKind::FfiResource => {
        return Err(format!(
          "E_WASM_TRAIT_TYPE_EVIDENCE: closed-union `.{method_name}` dispatch includes unsupported WASM member `{}`",
          member.kind.describe()
        ));
      }
      UnionMemberKind::Enum(_) => {
        if let Some(enum_def) = member.annotation.resolve_to_enum() {
          for variant in enum_def.variants() {
            if let Some(prev) = enum_variant_owners.insert(variant.tag.ref_str().to_owned(), idx)
              && prev != idx
            {
              return Err(format!(
                "E_WASM_TRAIT_TYPE_EVIDENCE: closed-union `.{method_name}` dispatch cannot distinguish multiple Enum members sharing variant `:{}` on WASM; narrow with `match` first",
                variant.tag.ref_str()
              ));
            }
          }
        }
        false
      }
      _ => false,
    };

    let callable = if let Some(trait_expr) = trait_expr_opt {
      resolve_static_trait_callable(trait_expr, method_name, member.annotation.as_ref(), file_ns)
        .map_err(|error| format!("E_WASM_TRAIT_RESOLUTION: {error}"))?
    } else {
      resolve_runtime_method_callable(member.annotation.as_ref(), true, method_name, file_ns)
        .map_err(|error| format!("E_WASM_TRAIT_RESOLUTION: {error}"))?
        .ok_or_else(|| {
          format!(
            "E_WASM_TRAIT_RESOLUTION: union member `{}` has no `.{method_name}` implementation",
            member.annotation.to_brief_string()
          )
        })?
    };

    if is_scalar {
      if scalar_kinds.len() >= 2 {
        return Err(
          "E_WASM_TRAIT_TYPE_EVIDENCE: closed-union trait dispatch cannot distinguish colliding unboxed scalar members on WASM; narrow with `match` first"
            .into(),
        );
      }
      scalar_branch = Some((member, callable));
    } else {
      heap_branches.push((member, callable));
    }
  }

  emit_expr(ctx, receiver_expr)?;
  let recv_local = ctx.alloc_local();
  ctx.emit(Instruction::LocalSet(recv_local));

  let mut trailing_locals = Vec::with_capacity(args.len().saturating_sub(1));
  for arg in &args[1..] {
    let ev = infer_wasm_value_evidence(ctx, arg);
    emit_expr(ctx, arg)?;
    let local = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(local));
    trailing_locals.push((local, ev));
  }

  let mk_local = |sym: &str| {
    Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from(sym),
      info: Arc::new(calcit_core::calcit::CalcitSymbolInfo {
        at_ns: Arc::from(ctx.source_ns.as_str()),
        at_def: Arc::from("__union_dispatch"),
      }),
      location: None,
      type_info: calcit_core::calcit::DYNAMIC_TYPE.clone(),
    })
  };

  let recv_sym = "__union_recv__".to_owned();
  let prev_recv_local = ctx.locals.insert(recv_sym.clone(), recv_local);
  let prev_recv_type = ctx.local_types.remove(&recv_sym);

  let mut saved_trailing = Vec::with_capacity(trailing_locals.len());
  let mut branch_args = Vec::with_capacity(args.len());
  branch_args.push(mk_local(&recv_sym));
  for (idx, (local, ev)) in trailing_locals.into_iter().enumerate() {
    let arg_sym = format!("__union_arg_{idx}__");
    let prev_local = ctx.locals.insert(arg_sym.clone(), local);
    let prev_type = match ev {
      Some(evidence) => ctx.local_types.insert(arg_sym.clone(), evidence),
      None => ctx.local_types.remove(&arg_sym),
    };
    saved_trailing.push((arg_sym.clone(), prev_local, prev_type));
    branch_args.push(mk_local(&arg_sym));
  }

  let restore_locals = |ctx: &mut WasmGenCtx| {
    match prev_recv_local {
      Some(v) => {
        ctx.locals.insert(recv_sym.clone(), v);
      }
      None => {
        ctx.locals.remove(&recv_sym);
      }
    }
    match &prev_recv_type {
      Some(t) => {
        ctx.local_types.insert(recv_sym.clone(), t.clone());
      }
      None => {
        ctx.local_types.remove(&recv_sym);
      }
    }
    for (arg_sym, prev_local, prev_type) in &saved_trailing {
      match prev_local {
        Some(v) => {
          ctx.locals.insert(arg_sym.clone(), *v);
        }
        None => {
          ctx.locals.remove(arg_sym);
        }
      }
      match prev_type {
        Some(t) => {
          ctx.local_types.insert(arg_sym.clone(), t.clone());
        }
        None => {
          ctx.local_types.remove(arg_sym);
        }
      }
    }
  };

  let emit_branch = |ctx: &mut WasmGenCtx, member: calcit_core::calcit::union_def::UnionMember, callable: Calcit| {
    let mut ev = WasmTypeEvidence::contract(member.annotation);
    ev.exact_impls = true;
    ctx.local_types.insert(recv_sym.clone(), ev);
    emit_resolved_method_call(ctx, callable, &branch_args)
  };

  let branch_count = heap_branches.len();
  for (member, callable) in heap_branches {
    if let Err(err) = emit_union_heap_member_check_i32(ctx, recv_local, &member) {
      restore_locals(ctx);
      return Err(err);
    }
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    if let Err(err) = emit_branch(ctx, member, callable) {
      restore_locals(ctx);
      return Err(err);
    }
    ctx.emit(Instruction::Else);
  }

  if let Some((member, callable)) = scalar_branch {
    if let Err(err) = emit_branch(ctx, member, callable) {
      restore_locals(ctx);
      return Err(err);
    }
  } else {
    ctx.emit(Instruction::Unreachable);
    ctx.emit(f64_const(0.0));
  }

  for _ in 0..branch_count {
    ctx.emit(Instruction::End);
  }

  restore_locals(ctx);
  Ok(())
}

/// Lower a trait-origin-preserving call through its proven receiver type.
fn emit_static_trait_call(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() < 3 {
    return Err("E_WASM_TRAIT_CALL: &trait-call expects a trait, method tag, and receiver".into());
  }
  let Calcit::Tag(method_name) = &args[1] else {
    return Err("E_WASM_TRAIT_CALL: method name must be a compile-time tag".into());
  };
  let receiver = infer_wasm_value_evidence(ctx, &args[2])
    .filter(|evidence| !nil_type_evidence_is_open(&evidence.annotation) && !evidence.annotation.contains_type_var())
    .ok_or_else(|| "E_WASM_TRAIT_TYPE_EVIDENCE: &trait-call requires a concrete receiver type".to_owned())?;
  let receiver_type = receiver.annotation;
  let expanded_receiver = expand_wasm_value_type(&receiver_type);
  if let CalcitTypeAnnotation::DynTrait(boxed_trait) = expanded_receiver.as_ref() {
    return dyn_trait::emit_dyn_trait_dispatch(ctx, boxed_trait, &args[0], method_name.ref_str(), &args[2..]);
  }
  let file_ns = ctx
    .specialization_stack
    .last()
    .and_then(|qualified| qualified.rsplit_once('/').map(|(ns, _)| ns.to_owned()))
    .unwrap_or_else(|| ctx.source_ns.clone());
  if let Some(union_def) = expanded_receiver.resolve_to_union() {
    return emit_closed_union_dispatch(ctx, &union_def, Some(&args[0]), method_name.ref_str(), &args[2..], &file_ns);
  }
  let nominal = receiver_type.resolve_to_enum().is_some()
    || receiver_type.resolve_to_struct().is_some()
    || matches!(receiver_type.as_ref(), CalcitTypeAnnotation::Custom(value) if matches!(value.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "struct"));
  if nominal && !receiver.exact_impls && !is_statically_coherent_nominal(ctx, receiver_type.as_ref()) {
    return Err(
      "E_WASM_TRAIT_TYPE_EVIDENCE: &trait-call requires the receiver's actual implementation identity, not only a data contract".into(),
    );
  }
  let callable = resolve_static_trait_callable(&args[0], method_name.ref_str(), receiver_type.as_ref(), &file_ns)
    .map_err(|error| format!("E_WASM_TRAIT_RESOLUTION: {error}"))?;
  emit_resolved_method_call(ctx, callable, &args[2..])
}

fn emit_not_as_i32(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "not")?;
  let ev = infer_wasm_evidence(ctx, &args[0]);
  let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
  match ty.as_ref() {
    CalcitTypeAnnotation::Never => {
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::Drop);
      ctx.emit(Instruction::I32Const(0));
      Ok(())
    }
    CalcitTypeAnnotation::Bool => {
      emit_expr_as_repr(ctx, &args[0], NativeValRepr::BoolI32)?;
      ctx.emit(Instruction::I32Eqz);
      Ok(())
    }
    _ => Err(format!(
      "E_NON_BOOL_CONDITION: not expects Bool in WASM, got `{}`",
      ty.to_brief_string()
    )),
  }
}

/// Emit instructions for builtin proc calls.
fn emit_proc_call(ctx: &mut WasmGenCtx, proc: &CalcitProc, args: &[Calcit]) -> Result<(), String> {
  match proc {
    CalcitProc::NativeTraitCall => emit_static_trait_call(ctx, args),
    // Arithmetic
    CalcitProc::NativeAdd => emit_binary(ctx, Instruction::F64Add, args),
    CalcitProc::NativeMinus => emit_binary(ctx, Instruction::F64Sub, args),
    CalcitProc::NativeMultiply => emit_binary(ctx, Instruction::F64Mul, args),
    CalcitProc::NativeDivide => emit_binary(ctx, Instruction::F64Div, args),
    CalcitProc::NativeNumberRem => {
      // Truncated remainder over safe integers; traps where native and JS raise an error.
      if args.len() != 2 {
        return Err("rem expects 2 args".into());
      }
      let a = ctx.alloc_local();
      let b = ctx.alloc_local();
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::LocalSet(a));
      emit_expr(ctx, &args[1])?;
      ctx.emit(Instruction::LocalSet(b));
      let mut checks = Vec::new();
      for operand in [a, b] {
        checks.extend([
          Instruction::LocalGet(operand),
          Instruction::F64Trunc,
          Instruction::LocalGet(operand),
          Instruction::F64Ne,
          Instruction::LocalGet(operand),
          Instruction::F64Abs,
          f64_const(9_007_199_254_740_991.0),
          Instruction::F64Gt,
          Instruction::I32Or,
        ]);
        component_trap_if(&mut checks);
      }
      checks.extend([Instruction::LocalGet(b), f64_const(0.0), Instruction::F64Eq]);
      component_trap_if(&mut checks);
      for instruction in checks {
        ctx.emit(instruction);
      }
      // Safe integers convert to i64 exactly, so the integer remainder is exact and never `-0`.
      ctx.emit(Instruction::LocalGet(a));
      ctx.emit(Instruction::I64TruncF64S);
      ctx.emit(Instruction::LocalGet(b));
      ctx.emit(Instruction::I64TruncF64S);
      ctx.emit(Instruction::I64RemS);
      ctx.emit(Instruction::F64ConvertI64S);
      Ok(())
    }

    // Comparisons — produce f64 (1.0 or 0.0)
    CalcitProc::NativeLessThan => emit_numeric_cmp(ctx, Instruction::F64Lt, args),
    CalcitProc::NativeGreaterThan => emit_numeric_cmp(ctx, Instruction::F64Gt, args),
    CalcitProc::NativeEquals => emit_equals(ctx, args),
    CalcitProc::Identical => {
      emit_identical_as_i32(ctx, args)?;
      ctx.emit(Instruction::F64ConvertI32U);
      Ok(())
    }
    CalcitProc::NativeCompare => {
      // &compare a b → -1.0 if a<b, 0.0 if a==b, 1.0 if a>b
      expect_arity(2, args, "&compare")?;
      let raw_a_ty = infer_wasm_static_type(ctx, &args[0]);
      let raw_b_ty = infer_wasm_static_type(ctx, &args[1]);
      let a_ty = raw_a_ty.as_ref().map(expand_wasm_value_type);
      let b_ty = raw_b_ty.as_ref().map(expand_wasm_value_type);
      let is_unsupported_wasm_compare_type = |ty: Option<&CalcitTypeAnnotation>| -> bool {
        let Some(ty) = ty else {
          return false;
        };
        match ty {
          CalcitTypeAnnotation::List(_)
          | CalcitTypeAnnotation::Tuple(_)
          | CalcitTypeAnnotation::Map(_, _)
          | CalcitTypeAnnotation::Set(_)
          | CalcitTypeAnnotation::Struct(_, _)
          | CalcitTypeAnnotation::StructValue(_)
          | CalcitTypeAnnotation::Enum(_, _)
          | CalcitTypeAnnotation::EnumValue(_)
          | CalcitTypeAnnotation::AnonymousEnum
          | CalcitTypeAnnotation::Fn(_)
          | CalcitTypeAnnotation::DynFn
          | CalcitTypeAnnotation::Method
          | CalcitTypeAnnotation::DynTrait(_)
          | CalcitTypeAnnotation::Any
          | CalcitTypeAnnotation::Ref(_, _)
          | CalcitTypeAnnotation::Buffer
          | CalcitTypeAnnotation::BufList
          | CalcitTypeAnnotation::CirruQuote
          | CalcitTypeAnnotation::StructDef(_)
          | CalcitTypeAnnotation::EnumDef(_)
          | CalcitTypeAnnotation::Trait(_)
          | CalcitTypeAnnotation::TraitSet(_)
          | CalcitTypeAnnotation::JsObject
          | CalcitTypeAnnotation::FfiResource => true,
          CalcitTypeAnnotation::TypeRef(_, _) => {
            ty.resolve_to_struct().is_some() || ty.resolve_to_enum().is_some() || ty.resolve_to_union().is_some()
          }
          _ => false,
        }
      };
      if is_unsupported_wasm_compare_type(a_ty.as_deref()) || is_unsupported_wasm_compare_type(b_ty.as_deref()) {
        return Err(
          "E_WASM_COMPARE_UNSUPPORTED: &compare on WASM only supports scalar, Tag, and String operands; heap containers/records cannot be compared by address"
            .into(),
        );
      }
      let a = ctx.alloc_local();
      let b = ctx.alloc_local();
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::LocalSet(a));
      emit_expr(ctx, &args[1])?;
      ctx.emit(Instruction::LocalSet(b));
      let scalar_compare_rank = |ty: Option<&CalcitTypeAnnotation>| -> Option<u8> {
        match ty {
          Some(CalcitTypeAnnotation::Nil) => Some(0),
          Some(CalcitTypeAnnotation::Unit) => Some(1),
          Some(CalcitTypeAnnotation::Bool) => Some(2),
          Some(CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) => Some(3),
          Some(CalcitTypeAnnotation::Tag) => Some(4),
          Some(CalcitTypeAnnotation::String) => Some(5),
          _ => None,
        }
      };
      if let (Some(left_rank), Some(right_rank)) = (scalar_compare_rank(a_ty.as_deref()), scalar_compare_rank(b_ty.as_deref()))
        && left_rank != right_rank
      {
        ctx.emit(f64_const(if left_rank < right_rank { -1.0 } else { 1.0 }));
        return Ok(());
      }
      let is_proven_numeric_scalar = |ty: Option<&CalcitTypeAnnotation>| {
        matches!(
          ty,
          Some(
            CalcitTypeAnnotation::Number
              | CalcitTypeAnnotation::Numeric(_)
              | CalcitTypeAnnotation::Bool
              | CalcitTypeAnnotation::Nil
              | CalcitTypeAnnotation::Unit
          )
        )
      };
      // `Tag` values are interned into monotonically increasing UTF-8-sorted IDs
      // in `tag_index`, so comparing two proven `Tag` operands compares UTF-8 order.
      if (is_proven_numeric_scalar(a_ty.as_deref()) && is_proven_numeric_scalar(b_ty.as_deref()))
        || (matches!(a_ty.as_deref(), Some(CalcitTypeAnnotation::Tag)) && matches!(b_ty.as_deref(), Some(CalcitTypeAnnotation::Tag)))
      {
        ctx.emit(Instruction::LocalGet(a));
        ctx.emit(Instruction::LocalGet(b));
        ctx.emit(Instruction::F64Lt);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
        ctx.emit(f64_const(-1.0));
        ctx.emit(Instruction::Else);
        ctx.emit(Instruction::LocalGet(a));
        ctx.emit(Instruction::LocalGet(b));
        ctx.emit(Instruction::F64Gt);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
        ctx.emit(f64_const(1.0));
        ctx.emit(Instruction::Else);
        ctx.emit(Instruction::LocalGet(a));
        ctx.emit(Instruction::LocalGet(a));
        ctx.emit(Instruction::F64Ne);
        ctx.emit(Instruction::F64ConvertI32U);
        ctx.emit(Instruction::LocalGet(b));
        ctx.emit(Instruction::LocalGet(b));
        ctx.emit(Instruction::F64Ne);
        ctx.emit(Instruction::F64ConvertI32U);
        ctx.emit(Instruction::F64Sub);
        ctx.emit(Instruction::End);
        ctx.emit(Instruction::End);
        return Ok(());
      }
      if matches!(a_ty.as_deref(), Some(CalcitTypeAnnotation::String)) && matches!(b_ty.as_deref(), Some(CalcitTypeAnnotation::String))
      {
        ctx.emit(Instruction::LocalGet(a));
        ctx.emit(Instruction::I32TruncF64U);
        ctx.emit(Instruction::LocalGet(b));
        ctx.emit(Instruction::I32TruncF64U);
        ctx.call_rt("__rt_str_compare");
        return Ok(());
      }
      // Strings are heap pointers: ordering them as numbers would compare
      // allocation addresses, so dispatch to the lexicographic runtime compare.
      // A string sorts after every non-string, matching native ordering.
      let a_is_string = emit_is_string(ctx, a)?;
      let b_is_string = emit_is_string(ctx, b)?;
      ctx.emit(Instruction::LocalGet(a_is_string));
      ctx.emit(Instruction::LocalGet(b_is_string));
      ctx.emit(Instruction::I32Or);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.emit(Instruction::LocalGet(a_is_string));
      ctx.emit(Instruction::LocalGet(b_is_string));
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.emit(Instruction::LocalGet(a));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalGet(b));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.call_rt("__rt_str_compare");
      ctx.emit(Instruction::Else);
      // One operand is a string; trap if the non-string operand is another heap object
      // instead of silently ordering it relative to strings.
      let non_str = ctx.alloc_local();
      ctx.emit(Instruction::LocalGet(b));
      ctx.emit(Instruction::LocalGet(a));
      ctx.emit(Instruction::LocalGet(a_is_string));
      ctx.emit(Instruction::Select);
      ctx.emit(Instruction::LocalSet(non_str));
      let non_str_is_heap = equality::emit_is_heap_value(ctx, non_str);
      ctx.emit(Instruction::LocalGet(non_str_is_heap));
      ctx.begin_block_if();
      ctx.emit(Instruction::Unreachable);
      ctx.emit(Instruction::End);
      ctx.emit(f64_const(1.0));
      ctx.emit(f64_const(-1.0));
      ctx.emit(Instruction::LocalGet(a_is_string));
      ctx.emit(Instruction::Select);
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::Else);
      // Reject non-string heap values (containers, records, closures, etc.) at runtime
      // instead of silently ordering them by allocation address.
      let a_is_heap = equality::emit_is_heap_value(ctx, a);
      let b_is_heap = equality::emit_is_heap_value(ctx, b);
      ctx.emit(Instruction::LocalGet(a_is_heap));
      ctx.emit(Instruction::LocalGet(b_is_heap));
      ctx.emit(Instruction::I32Or);
      ctx.begin_block_if();
      ctx.emit(Instruction::Unreachable);
      ctx.emit(Instruction::End);
      // if a < b then -1 else (if a > b then 1 else isnan(a) - isnan(b))
      ctx.emit(Instruction::LocalGet(a));
      ctx.emit(Instruction::LocalGet(b));
      ctx.emit(Instruction::F64Lt);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.emit(f64_const(-1.0));
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(a));
      ctx.emit(Instruction::LocalGet(b));
      ctx.emit(Instruction::F64Gt);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.emit(f64_const(1.0));
      ctx.emit(Instruction::Else);
      // neither below nor above: equal, or NaN involved; NaN sorts after every number
      ctx.emit(Instruction::LocalGet(a));
      ctx.emit(Instruction::LocalGet(a));
      ctx.emit(Instruction::F64Ne);
      ctx.emit(Instruction::F64ConvertI32U);
      ctx.emit(Instruction::LocalGet(b));
      ctx.emit(Instruction::LocalGet(b));
      ctx.emit(Instruction::F64Ne);
      ctx.emit(Instruction::F64ConvertI32U);
      ctx.emit(Instruction::F64Sub);
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::End);
      Ok(())
    }
    CalcitProc::Not => {
      expect_arity(1, args, "not")?;
      let ev = infer_wasm_evidence(ctx, &args[0]);
      let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
      match ty.as_ref() {
        CalcitTypeAnnotation::Never => emit_expr(ctx, &args[0]),
        CalcitTypeAnnotation::Bool => {
          emit_not_as_i32(ctx, args)?;
          ctx.emit(Instruction::F64ConvertI32U);
          Ok(())
        }
        _ => Err(format!(
          "E_NON_BOOL_CONDITION: not expects Bool in WASM, got `{}`",
          ty.to_brief_string()
        )),
      }
    }

    // Math (unary)
    CalcitProc::Floor => emit_unary(ctx, Instruction::F64Floor, args),
    CalcitProc::Ceil => emit_unary(ctx, Instruction::F64Ceil, args),
    CalcitProc::Round => emit_round_half_away(ctx, args),
    CalcitProc::Sqrt => emit_unary(ctx, Instruction::F64Sqrt, args),

    // integer?: a finite Number with no fractional part, not a safe-integer bound.
    CalcitProc::IsInteger => {
      expect_arity(1, args, "integer?")?;
      let v = ctx.alloc_local();
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::LocalSet(v));
      ctx.emit(Instruction::LocalGet(v));
      ctx.emit(Instruction::LocalGet(v));
      ctx.emit(Instruction::F64Trunc);
      // Infinities produce NaN here, so they cannot compare equal to zero.
      ctx.emit(Instruction::F64Sub);
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::F64ConvertI32U);
      Ok(())
    }

    // &number:fract: x - floor(x)
    CalcitProc::NativeNumberFract => {
      expect_arity(1, args, "&number:fract")?;
      let v = ctx.alloc_local();
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::LocalSet(v));
      ctx.emit(Instruction::LocalGet(v));
      ctx.emit(Instruction::LocalGet(v));
      ctx.emit(Instruction::F64Floor);
      ctx.emit(Instruction::F64Sub);
      Ok(())
    }
    CalcitProc::NativeNumberFits => emit_number_fits(ctx, args),
    CalcitProc::Sin => emit_software_or_host_trig(ctx, "sin", "__rt_math_sin", args),
    CalcitProc::Cos => emit_software_or_host_trig(ctx, "cos", "__rt_math_cos", args),
    CalcitProc::Pow => emit_pow(ctx, args),

    // type-of: reads the heap type header or returns :number for non-pointers.
    CalcitProc::TypeOf => emit_type_of(ctx, args),

    // type predicates
    CalcitProc::ListQuestion => emit_type_predicate(ctx, "list", args),
    CalcitProc::TagQuestion => emit_type_predicate(ctx, "tag", args),
    CalcitProc::SymbolQuestion => emit_type_predicate(ctx, "symbol", args),
    CalcitProc::NilQuestion => emit_nil_predicate(ctx, args),
    CalcitProc::StringQuestion => emit_type_predicate(ctx, "string", args),
    CalcitProc::MapQuestion => emit_type_predicate(ctx, "map", args),
    CalcitProc::NumberQuestion => emit_type_predicate(ctx, "number", args),
    CalcitProc::BoolQuestion => emit_type_predicate(ctx, "bool", args),
    CalcitProc::SetQuestion => emit_type_predicate(ctx, "set", args),
    // The current WASM heap ABI keeps its legacy storage tag numbers; these
    // strings are not exposed as Calcit language type names.
    CalcitProc::EnumQuestion => emit_type_predicate(ctx, "enum", args),
    CalcitProc::StructQuestion => emit_type_predicate(ctx, "struct", args),
    CalcitProc::FnQuestion => emit_type_predicate(ctx, "fn", args),

    // Recur
    CalcitProc::Recur => {
      let selections = validate_recur_evidence(ctx, args)?;
      // Check for spread: args may be [a1, ..., ak, ArgSpread, rest_list]
      let spread_pos = args.iter().position(|a| matches!(a, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));

      if let Some(pos) = spread_pos {
        // Spread recur: unpack rest list into remaining param slots.
        let explicit = &args[..pos];
        let rest_expr = args.get(pos + 1).ok_or("recur spread: missing list after &")?;
        let total = ctx.arg_indices.len();
        let n_explicit = explicit.len();
        if n_explicit >= total {
          return Err(format!("recur spread: too many explicit args ({n_explicit} >= {total})"));
        }
        let n_remaining = total - n_explicit; // includes rest-list slot

        // Evaluate spread list into a temp local.
        emit_expr(ctx, rest_expr)?;
        let spread_f64 = ctx.alloc_local();
        ctx.emit(Instruction::LocalSet(spread_f64));
        let spread_i32 = ctx.alloc_local_typed(ValType::I32);
        ctx.emit(Instruction::LocalGet(spread_f64));
        ctx.emit(Instruction::I32TruncF64U);
        ctx.emit(Instruction::LocalSet(spread_i32));

        // Evaluate explicit prefix args into temps matching each parameter's native repr.
        let mut temps = Vec::new();
        for (idx, arg) in explicit.iter().enumerate() {
          let target_repr = ctx.arg_indices.get(idx).map_or(NativeValRepr::F64, |&local| ctx.local_repr(local));
          let tmp = ctx.alloc_local_typed(target_repr.val_type());
          emit_expr_as_repr(ctx, arg, target_repr)?;
          ctx.emit(Instruction::LocalSet(tmp));
          temps.push(tmp);
        }

        // Extract (n_remaining - 1) individual elements from spread list for the remaining fixed slots.
        for i in 0..(n_remaining - 1) {
          let slot = explicit.len() + i;
          let target_repr = ctx.arg_indices.get(slot).map_or(NativeValRepr::F64, |&local| ctx.local_repr(local));
          let tmp = ctx.alloc_local_typed(target_repr.val_type());
          ctx.emit(Instruction::LocalGet(spread_i32));
          ctx.emit(Instruction::I32Const(((1 + i) * 8) as i32));
          ctx.emit(Instruction::I32Add);
          ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
          emit_unbox_f64_to_repr(ctx, target_repr);
          ctx.emit(Instruction::LocalSet(tmp));
          temps.push(tmp);
        }

        // Last slot: list_slice(spread, n_remaining-1) — the new rest list.
        let rest_repr = ctx
          .arg_indices
          .get(total - 1)
          .map_or(NativeValRepr::F64, |&local| ctx.local_repr(local));
        let rest_slice_local = ctx.alloc_local_typed(rest_repr.val_type());
        emit_list_slice_from_i32_local(ctx, spread_i32, n_remaining - 1)?;
        emit_unbox_f64_to_repr(ctx, rest_repr);
        ctx.emit(Instruction::LocalSet(rest_slice_local));
        temps.push(rest_slice_local);

        if temps.len() != total {
          return Err(format!("recur spread: computed {} temps but need {}", temps.len(), total));
        }

        // Copy temps into arg locals.
        for (i, &tmp) in temps.iter().enumerate() {
          ctx.emit(Instruction::LocalGet(tmp));
          ctx.emit(Instruction::LocalSet(ctx.arg_indices[i]));
        }
        emit_recur_selections(ctx, &selections);
        ctx.emit(Instruction::Br(ctx.block_depth));
        ctx.emit(Instruction::Unreachable);
        Ok(())
      } else {
        // Non-spread recur binds its arguments like a call (#1972): a missing
        // `?` parameter is nil and a `&` parameter receives the trailing
        // arguments as a new list.
        let total = ctx.arg_indices.len();
        let (required, rest) = ctx.recur_shape.unwrap_or((total, false));
        let positional = total - usize::from(rest);
        if args.len() < required || (!rest && args.len() > positional) {
          let expected = if rest {
            format!("at least {required}")
          } else if required == positional {
            positional.to_string()
          } else {
            format!("{required} to {positional}")
          };
          return Err(format!("recur arity mismatch: expected {expected}, got {}", args.len()));
        }
        // Evaluate all args into temp locals matching each parameter's native repr
        let rest_elem_storage = if rest {
          match ctx
            .recur_evidence
            .as_ref()
            .and_then(|types| types.get(positional))
            .map(|ev| &ev.storage)
          {
            Some(OpenStorage::Boxed) => OpenStorage::Boxed,
            Some(OpenStorage::ListOf(inner)) => (**inner).clone(),
            _ => OpenStorage::Unspecified,
          }
        } else {
          OpenStorage::Unspecified
        };
        let mut temps = Vec::with_capacity(positional);
        let loop_end = args.len().max(positional);
        for i in 0..loop_end {
          let arg = args.get(i).unwrap_or(&Calcit::Nil);
          let target_repr = if i < positional {
            ctx.arg_indices.get(i).map_or(NativeValRepr::F64, |&idx| ctx.local_repr(idx))
          } else {
            NativeValRepr::F64
          };
          let tmp = ctx.alloc_local_typed(target_repr.val_type());
          let storage = if i < positional {
            ctx
              .recur_evidence
              .as_ref()
              .and_then(|types| types.get(i))
              .map(|ev| ev.storage.clone())
              .unwrap_or_default()
          } else {
            rest_elem_storage.clone()
          };
          emit_storage_value(ctx, arg, target_repr, &storage)?;
          ctx.emit(Instruction::LocalSet(tmp));
          temps.push(tmp);
        }
        let trailing = if temps.len() > positional {
          temps.split_off(positional)
        } else {
          vec![]
        };
        if rest {
          let list = if rest_elem_storage == OpenStorage::Boxed {
            lists::emit_list_from_locals_desc(ctx, &trailing, strict_boxed_slot_desc())
          } else {
            let elem_descs: Vec<u32> = args[positional..]
              .iter()
              .map(|arg| ContainerSlotKind::infer_expr_slot_desc(ctx, arg))
              .collect();
            let joined = elem_descs
              .iter()
              .copied()
              .fold(ContainerSlotKind::EmptyUntyped as u32, heap::join_slot_desc_const);
            let has_unboxed = elem_descs
              .iter()
              .any(|&d| (d & heap::SLOT_KIND_MASK) == ContainerSlotKind::PureScalar as u32);
            let elem_desc = if (joined & heap::ELEM_STRICT_BOXED_FLAG) != 0 && has_unboxed {
              ContainerSlotKind::DynamicBoxed as u32
            } else {
              joined
            };
            lists::emit_list_from_locals_desc(ctx, &trailing, elem_desc)
          };
          temps.push(list);
        }
        // Copy temps back to arg locals
        for (i, &tmp) in temps.iter().enumerate() {
          ctx.emit(Instruction::LocalGet(tmp));
          ctx.emit(Instruction::LocalSet(ctx.arg_indices[i]));
        }
        emit_recur_selections(ctx, &selections);
        ctx.emit(Instruction::Br(ctx.block_depth)); // br to the recur loop
        // After unconditional br, mark as unreachable for the type checker
        ctx.emit(Instruction::Unreachable);
        Ok(())
      }
    }

    // Struct operations
    CalcitProc::NativeStruct => emit_struct_new(ctx, args),
    CalcitProc::NativeStructNth => emit_struct_nth(ctx, args),
    CalcitProc::NativeStructGet => emit_struct_get(ctx, args),
    CalcitProc::NativeStructCount => emit_struct_count(ctx, args),
    CalcitProc::NativeStructFieldTag => emit_struct_field_tag(ctx, args),
    CalcitProc::NativeStructDefinition => emit_struct_def(ctx, args),
    CalcitProc::NativeStructGetName => emit_struct_get_name(ctx, args),
    CalcitProc::NativeStructToMap => emit_struct_to_map(ctx, args),
    CalcitProc::NativeStructAssocAt => emit_struct_assoc_at(ctx, args),
    CalcitProc::NativeStructWithAt => emit_struct_with_at(ctx, args),
    CalcitProc::NativeStructAssoc | CalcitProc::NativeStructWith => Err(format!("{proc} not yet supported in WASM codegen")),
    CalcitProc::NativeStructFromMap
    | CalcitProc::NativeStructTryToMap
    | CalcitProc::NativeStructExtendAs
    | CalcitProc::NativeStructImpls
    | CalcitProc::NativeLooseStruct => Err(format!("Struct operation {proc} not yet supported in WASM codegen")),
    CalcitProc::NativeStructContains => emit_struct_contains(ctx, args),
    CalcitProc::NativeStructMatches => emit_struct_matches(ctx, args),

    // Enum operations
    CalcitProc::NativeEnum => emit_enum_new(ctx, args),
    CalcitProc::NativeEnumNth => emit_enum_nth(ctx, args),
    CalcitProc::NativeEnumCount => emit_enum_count(ctx, args),
    CalcitProc::NativeEnumValidate => Err("runtime enum validation is not supported in WASM".into()),
    // %:: enum variant constructor: (enum_class tag payload...) — ignore enum_class
    CalcitProc::NativeNamedEnumNew => emit_named_enum_new(ctx, args),
    CalcitProc::NativeEnumDefinition => emit_enum_definition(ctx, args),
    CalcitProc::NativeEnumParams => structs::emit_enum_params(ctx, args),
    CalcitProc::NativeEnumImpls | CalcitProc::NativeEnumDefHasVariant | CalcitProc::NativeEnumDefVariantArity => {
      Err(format!("Enum operation {proc} not yet supported in WASM codegen"))
    }
    CalcitProc::NativeEnumAssoc => emit_enum_assoc(ctx, args),

    // Bitwise operations — convert to i32, operate, convert back to f64
    CalcitProc::BitShl => emit_bitwise_binary(ctx, Instruction::I32Shl, args),
    CalcitProc::BitShr => emit_bitwise_binary(ctx, Instruction::I32ShrS, args),
    CalcitProc::BitAnd => emit_bitwise_binary(ctx, Instruction::I32And, args),
    CalcitProc::BitOr => emit_bitwise_binary(ctx, Instruction::I32Or, args),
    CalcitProc::BitXor => emit_bitwise_binary(ctx, Instruction::I32Xor, args),
    CalcitProc::BitNot => {
      expect_arity(1, args, "bit-not")?;
      emit_i32_operand(ctx, &args[0])?;
      ctx.emit(Instruction::I32Const(-1)); // all bits set
      ctx.emit(Instruction::I32Xor);
      ctx.emit(Instruction::F64ConvertI32S);
      Ok(())
    }

    // Raise — terminates execution
    CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable => {
      emit_trap_arguments(ctx, *proc, args)?;
      ctx.emit(Instruction::Unreachable);
      Ok(())
    }
    CalcitProc::Todo => {
      if args.len() > 1 {
        return Err(format!("todo! expects 0~1 arguments, got {}", args.len()));
      }
      if args.first().is_some_and(|arg| !matches!(arg, Calcit::Str(_))) {
        return Err("todo! expects an optional static String message".to_owned());
      }
      if let Some(arg) = args.first() {
        emit_expr(ctx, arg)?;
        ctx.emit(Instruction::Drop);
      }
      ctx.emit(Instruction::Unreachable);
      Ok(())
    }

    // ------- List operations -------
    CalcitProc::List => emit_list_new(ctx, args),
    CalcitProc::Append => emit_list_append(ctx, args),
    CalcitProc::Prepend => emit_list_prepend(ctx, args),
    CalcitProc::Butlast => emit_list_butlast(ctx, args),
    CalcitProc::NativeListAppend => emit_list_append(ctx, args),
    CalcitProc::NativeListPrepend => emit_list_prepend(ctx, args),
    CalcitProc::NativeListButlast => emit_list_butlast(ctx, args),
    CalcitProc::NativeListLast => emit_list_last(ctx, args),
    CalcitProc::NativeListSort => emit_list_sort(ctx, args),
    CalcitProc::NativeListRange => emit_range(ctx, args),
    CalcitProc::NativeListFoldl => emit_foldl(ctx, args),
    CalcitProc::NativeListFoldlShortcut => emit_foldl_shortcut(ctx, args),
    CalcitProc::NativeListCount => emit_ds_count(ctx, args),
    CalcitProc::NativeListNth => emit_list_nth(ctx, args),
    CalcitProc::NativeListFirst => emit_list_first(ctx, args),
    CalcitProc::NativeListRest => emit_list_rest(ctx, args),
    CalcitProc::NativeListEmpty => emit_ds_empty(ctx, args),
    CalcitProc::NativeListSlice => emit_list_slice(ctx, args),
    CalcitProc::NativeListReverse => emit_list_reverse(ctx, args),
    CalcitProc::NativeListConcat => emit_list_concat(ctx, args),
    CalcitProc::NativeListAssoc => emit_list_assoc(ctx, args),
    CalcitProc::NativeListAssocBefore => emit_list_assoc_before(ctx, args),
    CalcitProc::NativeListAssocAfter => emit_list_assoc_after(ctx, args),
    CalcitProc::NativeListDissoc => emit_list_dissoc(ctx, args),
    CalcitProc::NativeListToSet => emit_list_to_set(ctx, args),
    CalcitProc::NativeListContains => emit_list_contains(ctx, args),
    CalcitProc::NativeListIncludes => emit_list_includes(ctx, args),
    CalcitProc::NativeListQ => emit_list_q(ctx, args),

    // ------- BufList operations -------
    CalcitProc::NativeBufListNew => emit_buf_list_new(ctx, args),
    CalcitProc::NativeBufListPush => emit_buf_list_push(ctx, args),
    CalcitProc::NativeBufListConcat => emit_buf_list_concat(ctx, args),
    CalcitProc::NativeBufListToList => emit_buf_list_to_list(ctx, args),
    CalcitProc::NativeBufListCount => emit_buf_list_count(ctx, args),

    // ------- Map operations -------
    CalcitProc::NativeMap => emit_map_new(ctx, args),
    CalcitProc::NativeMapGet => emit_map_get_op(ctx, args),
    CalcitProc::NativeMapAssoc => emit_map_assoc(ctx, args),
    CalcitProc::NativeMapDissoc => emit_map_dissoc(ctx, args),
    CalcitProc::NativeMapCount => emit_ds_count(ctx, args),
    CalcitProc::NativeMapEmpty => emit_ds_empty(ctx, args),
    CalcitProc::NativeMapContains => emit_map_contains(ctx, args),
    CalcitProc::NativeMapIncludes => emit_map_includes(ctx, args),
    CalcitProc::ToPairs => emit_map_to_pairs(ctx, args),
    CalcitProc::NativeMapToList => emit_map_to_list(ctx, args),
    CalcitProc::NativeMapFoldKv => hof::emit_map_fold_kv(ctx, args),

    // ------- Set operations -------
    CalcitProc::Set => emit_set_new(ctx, args),
    CalcitProc::NativeInclude => emit_set_include(ctx, args),
    CalcitProc::NativeExclude => emit_set_exclude(ctx, args),
    CalcitProc::NativeSetCount => emit_ds_count(ctx, args),
    CalcitProc::NativeSetEmpty => emit_ds_empty(ctx, args),
    CalcitProc::NativeSetIncludes => emit_set_includes(ctx, args),
    CalcitProc::NativeSetToList => emit_set_to_list(ctx, args),
    CalcitProc::NativeDifference => emit_set_difference(ctx, args),
    CalcitProc::NativeUnion => emit_set_union(ctx, args),
    CalcitProc::NativeSetIntersection => emit_set_intersection(ctx, args),
    CalcitProc::NativeSetDestruct => emit_set_destruct(ctx, args),
    CalcitProc::NativeMerge => emit_map_merge(ctx, args),
    CalcitProc::NativeMapDiffNew => emit_map_diff_new(ctx, args),
    CalcitProc::NativeMapDiffKeys => emit_map_diff_keys(ctx, args),
    CalcitProc::NativeMapCommonKeys => emit_map_common_keys(ctx, args),
    CalcitProc::NativeMapDiffTriple => maps::emit_map_diff_triple(ctx, args),
    CalcitProc::NativeMapDestruct => emit_map_destruct(ctx, args),
    CalcitProc::NativeMapKeys => emit_map_keys(ctx, args),
    CalcitProc::NativeMapVals => emit_map_vals(ctx, args),
    CalcitProc::Range => emit_range(ctx, args),
    CalcitProc::NativeHash => emit_hash_proc(ctx, args),

    // ------- String operations -------
    CalcitProc::NativeStrCount => emit_str_count(ctx, args),
    CalcitProc::NativeStrUtf8ByteCount => emit_str_utf8_byte_count(ctx, args),
    CalcitProc::NativeBufferCount => emit_buffer_count(ctx, args),
    CalcitProc::NativeBufferFromUtf8 => emit_buffer_from_utf8(ctx, args),
    CalcitProc::NativeBufferToUtf8 => emit_buffer_to_utf8(ctx, args),
    CalcitProc::NativeStrEmpty => emit_str_empty(ctx, args),
    CalcitProc::NativeStrConcat => emit_str_concat(ctx, args),
    CalcitProc::NativeStrNth => emit_str_nth(ctx, args),
    CalcitProc::NativeStrFirst => emit_str_first(ctx, args),
    CalcitProc::NativeStrRest => emit_str_rest(ctx, args),
    CalcitProc::NativeStrSlice => emit_str_slice(ctx, args),
    CalcitProc::NativeStrCompare => emit_str_compare(ctx, args),
    CalcitProc::NativeStrContains => emit_str_contains(ctx, args),
    CalcitProc::NativeStrIncludes => emit_str_includes(ctx, args),
    CalcitProc::NativeStrFindIndex => emit_str_find_index(ctx, args),
    CalcitProc::NativeStrPadLeft => emit_str_pad_left(ctx, args),
    CalcitProc::NativeStrPadRight => emit_str_pad_right(ctx, args),
    CalcitProc::StartsWith => emit_str_starts_with(ctx, args),
    CalcitProc::EndsWith => emit_str_ends_with(ctx, args),
    CalcitProc::TurnString => emit_turn_string(ctx, args),
    CalcitProc::NativeStr => {
      let Some((value, trailing)) = args.split_first() else {
        return Err("&str requires at least one argument".into());
      };
      emit_display_string(ctx, value)?;
      for arg in trailing {
        emit_expr(ctx, arg)?;
        ctx.emit(Instruction::Drop);
      }
      Ok(())
    }
    CalcitProc::Trim => emit_trim(ctx, args),
    CalcitProc::IsBlank => emit_blank(ctx, args),
    CalcitProc::GetCharCode => emit_get_char_code(ctx, args),
    CalcitProc::ParseFloat => emit_parse_float(ctx, args),
    CalcitProc::CharFromCode => emit_char_from_code(ctx, args),
    CalcitProc::NativeStrReplace => emit_str_replace(ctx, args),
    CalcitProc::NativeStrEscape => emit_str_escape(ctx, args),
    CalcitProc::FormatCirruEdn => emit_format_cirru_edn(ctx, args),
    CalcitProc::JsonStringify => edn::emit_json_stringify(ctx, args, false),
    CalcitProc::JsonPretty => edn::emit_json_stringify(ctx, args, true),
    CalcitProc::JsonParse => edn_parse::emit_json_parse(ctx, args),
    CalcitProc::NativeTryParseJson => {
      expect_arity(2, args, "&try-parse-json")?;
      let prototype_type = infer_wasm_static_type(ctx, &args[0]);
      if !prototype_type.as_ref().is_some_and(|annotation| {
        let expanded = expand_wasm_value_type(annotation);
        matches!(expanded.as_ref(), CalcitTypeAnnotation::Never) || proven_disjoint_value_kind(&expanded) == Some("enum-def")
      }) {
        return Err("E_WASM_EDN_TYPE: &try-parse-json requires a statically known enum definition".into());
      }
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::Drop);
      edn_parse::emit_try_parse_json(ctx, &args[1..2])
    }
    CalcitProc::NativeTryParseJsonValue => {
      expect_arity(3, args, "&try-parse-json-value")?;
      for (idx, label) in [(0, "Result"), (1, "JsonValue")] {
        let prototype_type = infer_wasm_static_type(ctx, &args[idx]);
        if !prototype_type.as_ref().is_some_and(|annotation| {
          let expanded = expand_wasm_value_type(annotation);
          matches!(expanded.as_ref(), CalcitTypeAnnotation::Never) || proven_disjoint_value_kind(&expanded) == Some("enum-def")
        }) {
          return Err(format!(
            "E_WASM_EDN_TYPE: &try-parse-json-value requires a statically known {label} enum definition"
          ));
        }
        emit_expr(ctx, &args[idx])?;
        ctx.emit(Instruction::Drop);
      }
      edn_parse::emit_try_parse_json_value(ctx, &args[2..3])
    }
    CalcitProc::NativeTryParseEdnValue => {
      expect_arity(3, args, "&try-parse-edn-value")?;
      for (idx, label) in [(0, "Result"), (1, "EdnValue")] {
        let prototype_type = infer_wasm_static_type(ctx, &args[idx]);
        if !prototype_type.as_ref().is_some_and(|annotation| {
          let expanded = expand_wasm_value_type(annotation);
          matches!(expanded.as_ref(), CalcitTypeAnnotation::Never) || proven_disjoint_value_kind(&expanded) == Some("enum-def")
        }) {
          return Err(format!(
            "E_WASM_EDN_TYPE: &try-parse-edn-value requires a statically known {label} enum definition"
          ));
        }
        emit_expr(ctx, &args[idx])?;
        ctx.emit(Instruction::Drop);
      }
      let fn_idx = *ctx
        .fn_index
        .get("calcit.core/&edn:parse-pure")
        .ok_or_else(|| "missing calcit.core/&edn:parse-pure in WASM module".to_string())?;
      emit_direct_fn_call(ctx, fn_idx, 1, None, &args[2..3], NativeValRepr::F64)
    }
    CalcitProc::Split => emit_split(ctx, args),
    CalcitProc::SplitLines => emit_split_lines(ctx, args),

    // --- List higher-order and utility operations ---
    CalcitProc::NativeListDistinct => emit_list_distinct(ctx, args),

    // Higher-order list operations
    CalcitProc::Foldl => emit_foldl(ctx, args),
    CalcitProc::FoldrShortcut => emit_foldr_shortcut(ctx, args),

    // Static quoted expressions can be formatted without runtime reflection.
    CalcitProc::FormatToLisp => emit_format_to_lisp(ctx, args),
    CalcitProc::GetEnv => {
      expect_arity(1, args, "&get-env")?;
      if ctx.target == WasmTarget::Wasi && ctx.world == WasiWorld::Realtime {
        return Err(
          "E_WASI_REALTIME_CAPABILITY: `&get-env` is not supported in `--world realtime` (`calcit:realtime/realtime`)".into(),
        );
      }
      if ctx.target == WasmTarget::Wasi
        && ctx.boundary == WasmBoundary::Component
        && !ctx.runtime_fn_index.contains_key("__rt_wasi_get_env")
      {
        return Err("E_WASI_HTTP_CAPABILITY: `&get-env` needs a reachable WASI environment effect".into());
      }
      emit_expr(ctx, &args[0])?;
      let name = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(name));
      match ctx.target {
        WasmTarget::Core => {
          ctx.emit(Instruction::LocalGet(name));
          ctx.emit(Instruction::Call(resolve_host_import(ctx, "io", "get_env")?));
        }
        WasmTarget::Wasi => {
          ctx.emit(Instruction::LocalGet(name));
          ctx.emit(Instruction::I32TruncF64U);
          ctx.call_rt("__rt_wasi_get_env");
        }
      }
      // The host reports a missing variable as 0.0; present text (even empty) is a heap pointer.
      let value = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(value));
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      emit_option_enum(ctx, None)?;
      ctx.emit(Instruction::Else);
      emit_option_enum(ctx, Some(value))?;
      ctx.emit(Instruction::End);
      Ok(())
    }
    CalcitProc::GetArgs => {
      expect_arity(0, args, "get-args")?;
      if ctx.target != WasmTarget::Wasi {
        return Err("E_WASM_CAPABILITY: process arguments are unavailable for the core WASM target".into());
      }
      if ctx.world == WasiWorld::Http {
        return Err("E_WASI_HTTP_CAPABILITY: `get-args` is not supported in `--world http` (`wasi:http/proxy`); only HTTP incoming requests, response building, and stdio logging are available".into());
      }
      if ctx.world == WasiWorld::Realtime {
        return Err(
          "E_WASI_REALTIME_CAPABILITY: `get-args` is not supported in `--world realtime` (`calcit:realtime/realtime`)".into(),
        );
      }
      ctx.call_rt("__rt_wasi_get_args");
      Ok(())
    }
    CalcitProc::UnixTimeMs => {
      expect_arity(0, args, "unix-time-ms")?;
      emit_wasi_clock_ms(ctx, 0, "unix-time-ms")
    }
    CalcitProc::MonotonicTimeMs => {
      expect_arity(0, args, "monotonic-time-ms")?;
      emit_wasi_clock_ms(ctx, 1, "monotonic-time-ms")
    }
    CalcitProc::NativeWaitMs => emit_wasi_wait_ms(ctx, args),
    CalcitProc::NativeSecureRandomBytes => emit_wasi_secure_random_bytes(ctx, args),
    CalcitProc::NativeFsReadText | CalcitProc::NativeFsReadBytes | CalcitProc::NativeReadStdinText => emit_wasi_read(ctx, args, *proc),
    CalcitProc::NativeFsReadDir => emit_wasi_fs_read_dir(ctx, args),
    CalcitProc::NativeFsWriteText | CalcitProc::NativeFsWriteBytes => emit_wasi_fs_write(ctx, args, *proc),

    CalcitProc::Ref => {
      expect_arity(1, args, "ref")?;
      let value = ctx.alloc_local();
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::LocalSet(value));
      let ptr = ctx.alloc_local_typed(ValType::I32);
      let is_heap = ref_value_is_heap(ctx, &args[0])?;
      emit_bump_alloc(ctx, 24, ptr, "ref");
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.emit(Instruction::I32Const(i32::from(is_heap)));
      ctx.emit(Instruction::I32Store(mem_arg_i32(8)));
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::I32Store(mem_arg_i32(12)));
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Store(mem_arg_f64(16)));
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.emit(Instruction::F64ConvertI32U);
      Ok(())
    }
    CalcitProc::AtomDeref => {
      expect_arity(1, args, "&atom:deref")?;
      emit_ref_deref(ctx, &args[0])
    }

    CalcitProc::Quit => {
      expect_arity(1, args, "quit!")?;
      if ctx.target == WasmTarget::Wasi && ctx.world == WasiWorld::Http {
        return Err("E_WASI_HTTP_CAPABILITY: `quit!` is not supported in `--world http` (`wasi:http/proxy`); return `Result :err` from the handler instead".into());
      }
      if ctx.target == WasmTarget::Wasi && ctx.world == WasiWorld::Realtime {
        return Err(
          "E_WASI_REALTIME_CAPABILITY: `quit!` is not supported in `--world realtime` (`calcit:realtime/realtime`); return `Result :err` instead"
            .into(),
        );
      }
      emit_expr(ctx, &args[0])?;
      let code = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(code));
      if ctx.target == WasmTarget::Wasi {
        ctx.emit(Instruction::LocalGet(code));
        ctx.emit(f64_const(0.0));
        ctx.emit(Instruction::F64Lt);
        ctx.emit(Instruction::LocalGet(code));
        ctx.emit(f64_const(255.0));
        ctx.emit(Instruction::F64Gt);
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::LocalGet(code));
        ctx.emit(Instruction::LocalGet(code));
        ctx.emit(Instruction::F64Trunc);
        ctx.emit(Instruction::F64Ne);
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
        ctx.emit(Instruction::Unreachable);
        ctx.emit(Instruction::End);
        ctx.emit(Instruction::LocalGet(code));
        ctx.emit(Instruction::I32TruncF64U);
        let (module, name) = if ctx.boundary == WasmBoundary::Component {
          ("wasi:cli/exit@0.3.1", "exit-with-code")
        } else {
          ("wasi_snapshot_preview1", "proc_exit")
        };
        ctx.emit(Instruction::Call(resolve_host_import(ctx, module, name)?));
      }
      // Core WASM has no process-exit capability, and a conforming WASI host
      // never returns from either exit import. Trap if execution reaches here.
      ctx.emit(Instruction::Unreachable);
      ctx.emit(f64_const(0.0)); // unreachable, but keeps type stack valid
      Ok(())
    }

    // Runtime tag interning is not represented by the static WASM tag table,
    // so only statically proven Tag values or runtime Boxed(Tag) pass through.
    CalcitProc::TurnTag => {
      expect_arity(1, args, "turn-tag")?;
      let ev = infer_wasm_evidence(ctx, &args[0]);
      let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
      if matches!(ty.as_ref(), CalcitTypeAnnotation::Tag) {
        if ev.storage == OpenStorage::Boxed && ctx.has_boxed_json_scalars && ctx.tag_index.contains_key("tag") {
          let tmp = ctx.alloc_local();
          emit_expr(ctx, &args[0])?;
          ctx.emit(Instruction::LocalSet(tmp));
          emit_unbox_scalar_if_tag(ctx, tmp, "tag", false);
          ctx.emit(Instruction::LocalGet(tmp));
          Ok(())
        } else {
          emit_expr(ctx, &args[0])
        }
      } else if matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && ev.storage == OpenStorage::Boxed
        && ctx.tag_index.contains_key("tag")
      {
        let val = ctx.alloc_local();
        emit_expr(ctx, &args[0])?;
        ctx.emit(Instruction::LocalSet(val));
        let is_tag = emit_has_heap_tag(ctx, val, "tag");
        ctx.emit(Instruction::LocalGet(is_tag));
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
        ctx.emit(Instruction::LocalGet(val));
        ctx.emit(Instruction::I32TruncF64U);
        ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
        ctx.emit(Instruction::Else);
        ctx.emit(Instruction::Unreachable);
        ctx.emit(Instruction::End);
        Ok(())
      } else {
        Err("E_WASM_TAG_CONVERSION: turn-tag/to-tag requires runtime tag interning, which WASM does not support".into())
      }
    }

    // Runtime trait tables are intentionally not implemented in the internal
    // WASM validation backend. Preprocessing must eliminate these operations.
    CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits => {
      Err("runtime trait registration must be eliminated before WASM codegen".into())
    }

    CalcitProc::RegisterCalcitBuiltinImpls => Err("runtime builtin impl registration must be eliminated before WASM codegen".into()),

    // &impl::new — only valid as compile-time metadata for WASM.
    CalcitProc::NativeImplNew => Err("runtime trait impl construction must be eliminated before WASM codegen".into()),

    // &assert-traits — pass through statically proven receivers; open receivers remain unsupported.
    CalcitProc::NativeAssertTraits => emit_assert_traits(ctx, args),

    // &number:format — fixed-decimal formatting with half-away-from-zero rounding.
    CalcitProc::NativeNumberFormat => {
      expect_arity(2, args, "&number:format")?;
      emit_expr(ctx, &args[0])?; // value f64
      emit_expr(ctx, &args[1])?; // decimals f64
      ctx.call_rt("__rt_number_format");
      Ok(())
    }

    // &number:display-by — radix string formatting.
    CalcitProc::NativeNumberDisplayBy => {
      if args.len() != 2 {
        return Err("&number:display-by expects 2 args".into());
      }
      emit_expr(ctx, &args[0])?; // value f64
      emit_expr(ctx, &args[1])?; // radix f64
      ctx.call_rt("__rt_display_by");
      Ok(())
    }

    CalcitProc::NativeBuffer => emit_buffer_new(ctx, args),
    CalcitProc::Sort => emit_list_sort(ctx, args),

    // Not yet supported
    _ => Err(format!("E_WASM_UNSUPPORTED: unsupported proc in WASM: {proc}")),
  }
}

/// Emit the runtime refinement predicate used by the checked numeric conversion helpers.
fn emit_number_fits(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&number:fits?")?;
  let value = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(value));

  let target = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(target));

  let result = ctx.alloc_local_typed(ValType::I32);
  // Unknown runtime tags produce false. The Bool ABI has no recoverable error
  // payload, and a predicate must not turn dynamic input into a WASM trap.
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(result));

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
    let tag_id = *ctx.tag_index.get(refinement.tag_name()).ok_or_else(|| {
      format!(
        "numeric refinement tag :{} is missing from the WASM tag index",
        refinement.tag_name()
      )
    })?;
    ctx.emit(Instruction::LocalGet(target));
    ctx.emit(f64_const(tag_id as f64));
    ctx.emit(Instruction::F64Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
    emit_number_refinement_test(ctx, value, refinement);
    ctx.emit(Instruction::LocalSet(result));
    ctx.emit(Instruction::End);
  }

  ctx.emit(Instruction::LocalGet(result));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Leave an i32 predicate result on the WASM stack for one numeric refinement.
fn emit_number_refinement_test(ctx: &mut WasmGenCtx, value: u32, refinement: CalcitNumericRefinement) {
  match refinement {
    CalcitNumericRefinement::Float64 => ctx.emit(Instruction::I32Const(1)),
    CalcitNumericRefinement::Float32 => {
      // Equality after an f32 roundtrip rejects NaN and values that lose precision.
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::F32DemoteF64);
      ctx.emit(Instruction::F64PromoteF32);
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::F64Eq);
    }
    CalcitNumericRefinement::Char => {
      // Validate Unicode scalar value: integer in 0..=0x10FFFF excluding UTF-16 surrogates 0xD800..=0xDFFF.
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Ge);
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(f64_const(0x10_FFFF as f64));
      ctx.emit(Instruction::F64Le);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::F64Trunc);
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::I32Const(-0x800));
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::I32Const(0xD800));
      ctx.emit(Instruction::I32Ne);
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::End);
    }
    refinement => {
      let (min, max) = match refinement {
        CalcitNumericRefinement::Int8 => (-128.0, 127.0),
        CalcitNumericRefinement::UInt8 => (0.0, 255.0),
        CalcitNumericRefinement::Int16 => (-32_768.0, 32_767.0),
        CalcitNumericRefinement::UInt16 => (0.0, 65_535.0),
        CalcitNumericRefinement::Int32 => (i32::MIN as f64, i32::MAX as f64),
        CalcitNumericRefinement::UInt32 => (0.0, u32::MAX as f64),
        CalcitNumericRefinement::Int64 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
        CalcitNumericRefinement::UInt64 => (0.0, 9_007_199_254_740_991.0),
        CalcitNumericRefinement::Float32 | CalcitNumericRefinement::Float64 | CalcitNumericRefinement::Char => unreachable!(),
      };
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(f64_const(min));
      ctx.emit(Instruction::F64Ge);
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(f64_const(max));
      ctx.emit(Instruction::F64Le);
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::F64Trunc);
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::I32And);
    }
  }
}

fn expr_uses_buffer_to_utf8(expr: &Calcit) -> bool {
  match expr {
    Calcit::List(xs) => xs.iter().any(expr_uses_buffer_to_utf8),
    Calcit::Fn { info, .. } => info.body.iter().any(expr_uses_buffer_to_utf8),
    Calcit::Proc(CalcitProc::NativeBufferToUtf8) => true,
    Calcit::Thunk(thunk) => expr_uses_buffer_to_utf8(thunk.get_code()),
    Calcit::Map(map) => map.iter().any(|(k, v)| expr_uses_buffer_to_utf8(k) || expr_uses_buffer_to_utf8(v)),
    Calcit::Set(set) => set.iter().any(expr_uses_buffer_to_utf8),
    Calcit::Recur(args) => args.iter().any(expr_uses_buffer_to_utf8),
    _ => false,
  }
}

/// Elide `&assert-traits` when the receiver type and trait are statically resolved.
fn emit_assert_traits(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&assert-traits")?;
  let file_ns = ctx
    .specialization_stack
    .last()
    .and_then(|qualified| qualified.rsplit_once('/').map(|(ns, _)| ns))
    .unwrap_or(&ctx.source_ns)
    .to_owned();
  let Ok(trait_def) = dyn_trait::resolve_wasm_trait_def(&args[1], &file_ns) else {
    return Err(
      "runtime trait assertions are not supported by the internal WASM backend; make the receiver type statically resolvable".into(),
    );
  };
  let Some(receiver_ty) = infer_wasm_static_type(ctx, &args[0]).map(|ty| expand_wasm_value_type(&ty)) else {
    return Err(
      "runtime trait assertions are not supported by the internal WASM backend; make the receiver type statically resolvable".into(),
    );
  };
  if type_statically_implements_trait(receiver_ty.as_ref(), trait_def.as_ref()) {
    emit_expr(ctx, &args[0])
  } else {
    Err("runtime trait assertions are not supported by the internal WASM backend; make the receiver type statically resolvable".into())
  }
}

/// Emit `&buffer` construction from static or runtime byte/hex-string operands.
fn emit_buffer_new(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let mut byte_locals = Vec::with_capacity(args.len());
  for arg in args {
    match arg {
      Calcit::Number(n) => {
        byte_locals.push(ctx.alloc_i32(i32::from(n.round() as u8)));
      }
      Calcit::Str(s) => {
        if s.len() == 2
          && s.bytes().all(|b| b.is_ascii_hexdigit())
          && let Ok(byte) = u8::from_str_radix(s, 16)
        {
          byte_locals.push(ctx.alloc_i32(i32::from(byte)));
        } else {
          ctx.emit(Instruction::Unreachable);
          byte_locals.push(ctx.alloc_i32(0));
        }
      }
      _ => {
        let static_ty = infer_wasm_static_type(ctx, arg).map(|ty| expand_wasm_value_type(&ty));
        match static_ty.as_deref() {
          Some(CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) => {
            emit_expr(ctx, arg)?;
            ctx.call_rt("__rt_buffer_number_to_u8");
            let b = ctx.alloc_local_typed(ValType::I32);
            ctx.emit(Instruction::LocalSet(b));
            byte_locals.push(b);
          }
          Some(CalcitTypeAnnotation::String) => {
            let str_ptr = emit_ptr_to_i32(ctx, arg)?;
            ctx.emit(Instruction::LocalGet(str_ptr));
            ctx.call_rt("__rt_parse_hex_byte");
            let b = ctx.alloc_local_typed(ValType::I32);
            ctx.emit(Instruction::LocalSet(b));
            byte_locals.push(b);
          }
          Some(other)
            if matches!(
              proven_disjoint_value_kind(other),
              Some(
                "nil"
                  | "unit"
                  | "bool"
                  | "tag"
                  | "list"
                  | "map"
                  | "set"
                  | "buffer"
                  | "struct"
                  | "enum"
                  | "struct-def"
                  | "enum-def"
                  | "fn"
                  | "ref"
                  | "buf-list"
                  | "cirru-quote"
                  | "any"
              )
            ) =>
          {
            emit_expr(ctx, arg)?;
            ctx.emit(Instruction::Drop);
            ctx.emit(Instruction::Unreachable);
            byte_locals.push(ctx.alloc_i32(0));
          }
          _ => {
            emit_expr(ctx, arg)?;
            ctx.call_rt("__rt_buffer_arg_to_u8");
            let b = ctx.alloc_local_typed(ValType::I32);
            ctx.emit(Instruction::LocalSet(b));
            byte_locals.push(b);
          }
        }
      }
    }
  }

  let byte_len = args.len();
  let padded = (byte_len + 7) & !7;
  let payload = (8 + padded) as i32;
  let buf_ptr = ctx.alloc_local_typed(ValType::I32);
  heap::emit_bump_alloc(ctx, payload, buf_ptr, "buffer");
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(f64_const(byte_len as f64));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  for (idx, b_local) in byte_locals.iter().enumerate() {
    ctx.emit(Instruction::LocalGet(buf_ptr));
    ctx.emit(Instruction::LocalGet(*b_local));
    ctx.emit(Instruction::I32Store8(mem_arg_byte(8 + idx as u64)));
  }
  ctx.ptr_to_f64(buf_ptr);
  Ok(())
}

fn emit_buffer_count(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&buffer:count")?;
  emit_expr(ctx, &args[0])?;
  ctx.call_rt("__rt_buffer_count");
  Ok(())
}

fn emit_buffer_from_utf8(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&buffer:from-utf8")?;
  emit_expr(ctx, &args[0])?;
  ctx.call_rt("__rt_buffer_from_utf8");
  Ok(())
}

fn emit_buffer_to_utf8(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&buffer:to-utf8")?;
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::Drop);
  let buf_ptr = ctx.alloc_local_typed(ValType::I32);
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(buf_ptr));

  let byte_len = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(byte_len));

  let data_ptr = ctx.i32_offset(buf_ptr, 8);
  ctx.emit(Instruction::LocalGet(data_ptr));
  ctx.emit(Instruction::LocalGet(byte_len));
  ctx.call_rt("__rt_utf8_valid");

  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(Instruction::LocalGet(data_ptr));
  ctx.emit(Instruction::LocalGet(byte_len));
  ctx.call_rt("__str_new");
  let decoded = ctx.alloc_local();
  ctx.emit(Instruction::LocalSet(decoded));
  heap::emit_result_enum(ctx, "ok", decoded)?;
  ctx.emit(Instruction::Else);
  let err_ptr = *ctx
    .string_pool
    .get("invalid UTF-8 bytes")
    .ok_or_else(|| String::from("internal UTF-8 error literal missing from string pool"))?;
  let err_local = ctx.alloc_local();
  ctx.emit(f64_const(err_ptr as f64));
  ctx.emit(Instruction::LocalSet(err_local));
  heap::emit_result_enum(ctx, "err", err_local)?;
  ctx.emit(Instruction::End);
  Ok(())
}

/// Emit `round`: nearest integer with ties away from zero (`f64.nearest` rounds
/// ties to even). Computes `trunc(x) + copysign(|x - trunc(x)| >= 0.5, x)`; the
/// fractional part is exact, `-0.4` keeps `-0`, and NaN/Infinity pass through.
fn emit_round_half_away(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "round")?;
  emit_expr(ctx, &args[0])?;
  let x = ctx.alloc_local();
  let t = ctx.alloc_local();
  ctx.emit(Instruction::LocalTee(x));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::LocalTee(t));
  ctx.emit(Instruction::LocalGet(x));
  ctx.emit(Instruction::LocalGet(t));
  ctx.emit(Instruction::F64Sub);
  ctx.emit(Instruction::F64Abs);
  ctx.emit(f64_const(0.5));
  ctx.emit(Instruction::F64Ge);
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::LocalGet(x));
  ctx.emit(Instruction::F64Copysign);
  ctx.emit(Instruction::F64Add);
  Ok(())
}

fn emit_unary(ctx: &mut WasmGenCtx, instr: Instruction<'static>, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 1 {
    // keep explicit for clarity in math ops
    return Err(format!("{instr:?} expects 1 arg, got {}", args.len()));
  }
  emit_expr(ctx, &args[0])?;
  ctx.emit(instr);
  Ok(())
}

/// Emit `type-of v`, preserving proven scalar kinds before inspecting memory.
/// Heap objects carry a type tag at `raw_base` (ptr - 8); values without
/// concrete scalar evidence retain the existing pointer heuristic below.
///
/// Pointer detection heuristic (enough for core-library usage patterns):
/// - value must be a finite integer (== trunc(v))
/// - value must be within `[HEAP_BASE + 8, current_heap_ptr)` (logical ptrs begin
///   8 bytes after the raw base)
/// - the i32 offset at `(ptr - 8)` must contain a registered type tag id
///
/// Open values failing these checks retain the existing `:number` fallback.
/// Nullable/open scalar values remain ambiguous under the erased f64 ABI.
fn emit_type_of(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 1 {
    return Err(format!("type-of expects 1 arg, got {}", args.len()));
  }
  if let Some(static_ty) = infer_wasm_static_type(ctx, &args[0]) {
    let expanded = expand_wasm_value_type(&static_ty);
    if matches!(expanded.as_ref(), CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn) {
      let tag = get_type_tag(ctx, "fn");
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::Drop);
      ctx.emit(f64_const(tag));
      return Ok(());
    }
    if let Some(kind) = proven_scalar_kind(&static_ty) {
      let tag = get_type_tag(ctx, kind);
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::Drop);
      ctx.emit(f64_const(tag));
      return Ok(());
    }
  }
  // A WASM enum header stores Boolean heads in 0..=1 and Tag IDs above them.
  // Read that discriminant before the ordinary f64 result erases its kind.
  if let Calcit::List(xs) = &args[0]
    && matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeEnumNth)))
    && xs.len() == 3
    && matches!(&xs[2], Calcit::Number(n) if *n == 0.0)
  {
    let ptr = emit_ptr_to_i32(ctx, &xs[1])?;
    ctx.emit(f64_const(get_type_tag(ctx, "bool")));
    ctx.emit(f64_const(get_type_tag(ctx, "tag")));
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32LeU);
    ctx.emit(Instruction::Select);
    return Ok(());
  }
  let v_local = ctx.alloc_local_typed(ValType::F64);
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(v_local));
  methods::emit_type_of_local(ctx, v_local);
  Ok(())
}

/// Emit a type predicate like `list?`. Compares `type-of v` with the given
/// type tag and pushes 1.0 (true) or 0.0 (false).
fn emit_type_predicate(ctx: &mut WasmGenCtx, type_name: &str, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 1 {
    return Err(format!("{}? expects 1 arg, got {}", type_name, args.len()));
  }
  let expected_tag = get_type_tag(ctx, type_name);
  // Emit type-of, which leaves a tag f64 on the stack
  emit_type_of(ctx, args)?;
  // Compare with expected tag
  ctx.emit(f64_const(expected_tag));
  ctx.emit(Instruction::F64Eq);
  // Convert i32 boolean to f64
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Lower nil? from static type evidence. The current scalar WASM ABI uses the
/// same f64 bits for nil, false, and numeric zero, so value comparison cannot
/// preserve Calcit semantics. Concrete types make the result decidable while
/// the expression is still evaluated exactly once for effects.
fn emit_nil_predicate(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "nil?")?;
  let evidence = infer_wasm_value_evidence(ctx, &args[0]);
  if evidence.as_ref().is_some_and(|ev| ev.storage == OpenStorage::Boxed) {
    return emit_type_predicate(ctx, "nil", args);
  }
  let annotation = evidence
    .map(|ev| ev.annotation)
    .ok_or_else(|| "E_WASM_NIL_TYPE_EVIDENCE: nil? requires a statically proven argument type in the current scalar ABI".to_owned())?;
  match annotation.as_ref() {
    CalcitTypeAnnotation::Nil => {
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::Drop);
      ctx.emit(f64_const(1.0));
    }
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) if wasm_non_nil_value_is_nonzero(inner) => {
      if ctx.has_boxed_json_scalars && ctx.tag_index.contains_key("nil") {
        let v = ctx.alloc_local();
        emit_expr(ctx, &args[0])?;
        ctx.emit(Instruction::LocalSet(v));
        let is_boxed_nil = emit_has_heap_tag(ctx, v, "nil");
        ctx.emit(Instruction::LocalGet(v));
        ctx.emit(f64_const(0.0));
        ctx.emit(Instruction::F64Eq);
        ctx.emit(Instruction::LocalGet(is_boxed_nil));
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::F64ConvertI32U);
      } else {
        emit_expr(ctx, &args[0])?;
        ctx.emit(f64_const(0.0));
        ctx.emit(Instruction::F64Eq);
        ctx.emit(Instruction::F64ConvertI32U);
      }
    }
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => {
      return Err(format!(
        "E_WASM_NIL_TYPE_EVIDENCE: nil? cannot distinguish nil from a zero-valued nil-join {} payload in the current scalar ABI",
        inner.to_brief_string()
      ));
    }
    annotation if nil_type_evidence_is_open(annotation) => {
      return Err(format!(
        "E_WASM_NIL_TYPE_EVIDENCE: nil? cannot distinguish nil from false or 0 for open type `{}`",
        annotation.to_brief_string()
      ));
    }
    _ => {
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::Drop);
      ctx.emit(f64_const(0.0));
    }
  }
  Ok(())
}

fn emit_software_or_host_trig(ctx: &mut WasmGenCtx, proc_name: &str, rt_fn: &str, args: &[Calcit]) -> Result<(), String> {
  if ctx.target == WasmTarget::Wasi || ctx.boundary == WasmBoundary::Component {
    expect_arity(1, args, proc_name)?;
    emit_expr(ctx, &args[0])?;
    ctx.call_rt(rt_fn);
    return Ok(());
  }
  emit_host_call(ctx, proc_name, args)
}

/// `pow` through pure-WASM `libm` on WASI / Component targets or the host import on Core Native,
/// keeping the IEEE 754 fast path hosts like JS `Math.pow` get wrong: `pow 1 y` is 1 for any y,
/// and `pow -1 ±inf` is 1.
fn emit_pow(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "pow")?;
  let x = ctx.alloc_local();
  let y = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(x));
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(y));
  ctx.emit(Instruction::LocalGet(x));
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::LocalGet(x));
  ctx.emit(Instruction::F64Abs);
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::LocalGet(y));
  ctx.emit(Instruction::F64Abs);
  ctx.emit(f64_const(f64::INFINITY));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(x));
  ctx.emit(Instruction::LocalGet(y));
  if ctx.target == WasmTarget::Wasi || ctx.boundary == WasmBoundary::Component {
    ctx.call_rt("__rt_math_pow");
  } else {
    ctx.emit(Instruction::Call(resolve_host_import(ctx, "math", "pow")?));
  }
  ctx.emit(Instruction::End);
  Ok(())
}

#[cfg(test)]
fn tests_option_enum_def_for_codec() -> Arc<CalcitEnumDef> {
  let prototype = calcit_core::calcit::CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("calcit.core/Option")),
      name: cirru_edn::EdnTag::new("Option"),
      fields: Arc::new(vec![cirru_edn::EdnTag::new("none"), cirru_edn::EdnTag::new("some")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone(); 2]),
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![
      Calcit::from(vec![]),
      Calcit::from(vec![CalcitTypeAnnotation::TypeVar(Arc::from("T")).to_calcit()]),
    ],
  );
  Arc::new(CalcitEnumDef::from_struct(prototype).expect("valid test Option enum"))
}

#[cfg(test)]
fn tests_flag_enum_def_with_none() -> Arc<CalcitEnumDef> {
  let prototype = calcit_core::calcit::CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("app.main/Flag")),
      name: cirru_edn::EdnTag::new("Flag"),
      fields: Arc::new(vec![cirru_edn::EdnTag::new("none")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![Calcit::from(vec![])],
  );
  Arc::new(CalcitEnumDef::from_struct(prototype).expect("valid test Flag enum"))
}

#[cfg(test)]
fn tests_state_enum_def_for_codec() -> Arc<CalcitEnumDef> {
  let prototype = calcit_core::calcit::CalcitStructValue::from_values(
    Arc::new(CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: Some(Arc::from("app.main/State")),
      name: cirru_edn::EdnTag::new("State"),
      fields: Arc::new(vec![cirru_edn::EdnTag::new("ready")]),
      declaration_fields: None,
      field_types: Arc::new(vec![DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    }),
    vec![Calcit::from(vec![])],
  );
  Arc::new(CalcitEnumDef::from_struct(prototype).expect("valid test State enum"))
}

#[cfg(test)]
mod tests;
