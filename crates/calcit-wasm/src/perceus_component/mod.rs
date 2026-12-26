//! Perceus `cabi_realloc` + Canonical ABI codecs + WASI 0.3.1 `wasi:cli/command`
//! and `wasi:http/proxy@0.2.12` Component emission & packaging.
//!
//! All Canonical ABI allocations (`cabi_realloc`) and deallocations (`$cabi_free`)
//! route directly through Perceus `FN_ALLOC` / `FN_FREE`, sharing a single
//! `$live_allocs` ledger and recycling through both small (`< 1024` bytes) and
//! large (`>= 1024` bytes) free lists with zero memory or handle leaks.

mod cabi_adapters;
mod cabi_memory;
mod cabi_types;
mod expr_hooks;
mod http_proxy;
mod plan;
mod validation;
mod wasi_03_runtime;
mod wasi_preview1_runtime;

use std::collections::{BTreeMap, HashMap, HashSet};

use wasm_encoder::{
  CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection, ImportSection, Instruction, MemArg, TypeSection,
  ValType,
};

use calcit_core::perceus_rc::PerceusFn;

use crate::perceus_codegen::{
  CompileEnv, DESC_BUFFER, DESC_STRING, EnumLayout, PerceusCodegenError, PerceusWasmOptions, StructLayout, UserFnInfo,
  classify_ownership, intern_wasm_sig,
};
use crate::{Wasi02Version, WasiWorld};

pub(crate) use cabi_types::{CabiExportAdapter, CabiImportAdapter, CabiType};
pub(crate) use expr_hooks::{
  emit_component_raise_spread_stderr, emit_component_raise_stderr, emit_component_stdio_line, is_wasi_core_intrinsic,
  try_emit_wasi_core_call, try_emit_wasi_method, try_emit_wasi_proc,
};
pub(crate) use plan::prepare_component_for_program;

use cabi_memory::{
  build_cabi_drop_mem_fn, build_cabi_free_fn, build_cabi_realloc_fn, build_copy_bytes_to_perceus_fn, build_utf8_valid_fn,
};
use cabi_types::{cabi_flat_types, cabi_owns_memory, collect_cabi_drop_types};
use plan::cabi_export_wasm_sig;
use validation::validate_http_entry_signature;
use wasi_03_runtime::build_wasi_03_route_path_fn;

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

const HTTP_STREAM_ALREADY_COMMITTED_MSG: &[u8] = b"response stream already committed";
const HTTP_STREAM_BAD_STATUS_MSG: &[u8] = b"invalid HTTP status code: expected integer in 200..599";
const HTTP_STREAM_CONTENT_LENGTH_MSG: &[u8] = b"streaming HTTP response cannot specify Content-Length header";
const HTTP_STREAM_BAD_HEADER_MSG: &[u8] = b"invalid or forbidden HTTP response header";
const HTTP_STREAM_OPEN_FAIL_MSG: &[u8] = b"failed to open outgoing HTTP response stream";
const HTTP_STREAM_INACTIVE_WRITER_MSG: &[u8] = b"stream write failed: writer is closed or inactive";
const HTTP_STREAM_WRITE_FAIL_MSG: &[u8] = b"stream write failed";

const READ_STDIN_ERR_MSG: &[u8] = b"read-stdin-text failed: host read error, invalid UTF-8, or input exceeds 4 MiB";
const FS_READ_ERR_MSG: &[u8] = b"FsPath .read-text failed: host read error, invalid UTF-8, denied path, or file exceeds 4 MiB";
const FS_READ_BYTES_ERR_MSG: &[u8] = b"FsPath .read-bytes failed: host read error, denied path, or file exceeds 4 MiB";
const FS_WRITE_ERR_MSG: &[u8] = b"FsPath .write-text! failed: host write error, denied path, or payload exceeds 4 MiB";
const FS_CREATE_DIR_ALL_ERR_MSG: &[u8] = b"FsPath .create-dir-all! failed: host error or denied path";
const FS_REMOVE_FILE_ERR_MSG: &[u8] = b"FsPath .remove-file! failed: host error or denied path";
const FS_RENAME_ERR_MSG: &[u8] = b"FsPath .rename! failed: host error or denied path";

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
  wasi_version: Wasi02Version,

  uses_stdout: bool,
  uses_stderr: bool,
  uses_args: bool,
  uses_env: bool,
  uses_env_map: bool,
  uses_exit: bool,
  uses_stdin: bool,
  uses_stdin_line: bool,
  uses_fs_read: bool,
  uses_fs_write: bool,
  uses_fs_read_dir: bool,
  uses_fs_exists: bool,
  uses_fs_create_dir_all: bool,
  uses_fs_remove_file: bool,
  uses_fs_rename: bool,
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
  pub(crate) fn_cli_env_map: Option<u32>,
  pub(crate) fn_cli_read_stdin: Option<u32>,
  pub(crate) fn_cli_read_stdin_line: Option<u32>,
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
  fn_fs_stat_at: Option<u32>,
  pub(crate) fn_fs_exists: Option<u32>,
  pub(crate) fn_fs_create_dir_all: Option<u32>,
  pub(crate) fn_fs_remove_file: Option<u32>,
  pub(crate) fn_fs_rename: Option<u32>,
  fn_wasi_cli_run: Option<(u32, u32, bool, bool)>, // (run_idx, entry_idx, entry_ret_is_heap, is_async)

  // WASI HTTP 0.2.12 helper function indices & streaming state
  fn_http_write_all: Option<u32>,
  fn_http_send_plain: Option<u32>,
  pub(crate) fn_http_stream_write_chunk: Option<u32>,
  pub(crate) fn_http_stream_response: Option<u32>,
  fn_http_handle: Option<(u32, u32)>, // (handle_idx, entry_idx)
  pub(crate) is_http_streaming: bool,
  pub(crate) uses_http_response_stream: bool,
  pub(crate) http_stream_globals: Option<HttpStreamGlobals>,
  pub(crate) http_out_stream_globals: Option<HttpResponseStreamGlobals>,
  pub(crate) function_names: Vec<(u32, String)>,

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
  http_stream_writer_layout: Option<StructLayout>,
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct HttpResponseStreamGlobals {
  pub(crate) resp_outparam: u32,
  pub(crate) is_head_req: u32,
  pub(crate) committed: u32,
  pub(crate) next_writer_seq: u32,
  pub(crate) active_writer_seq: u32,
  pub(crate) active_out_stream: u32,
  pub(crate) active_suppress_body: u32,
  pub(crate) write_failed: u32,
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

  fn uses_any_wasi_03_fs(&self) -> bool {
    self.uses_fs_read
      || self.uses_fs_write
      || self.uses_fs_read_dir
      || self.uses_fs_exists
      || self.uses_fs_create_dir_all
      || self.uses_fs_remove_file
      || self.uses_fs_rename
  }

  fn uses_async_wasi_cli(&self) -> bool {
    self.uses_stdout
      || self.uses_stderr
      || self.uses_stdin
      || self.uses_any_wasi_03_fs()
      || self.uses_wait
      || self.import_adapters.values().any(|a| a.is_async)
  }

  fn is_scoped_stream_export(&self, owner: &str) -> bool {
    self.export_adapters.iter().any(|a| a.owner == owner && a.stream_consumer.is_some())
  }

  pub(crate) fn host_import_names(&self) -> impl Iterator<Item = (u32, String)> + '_ {
    self
      .host_imports
      .iter()
      .enumerate()
      .map(|(i, spec)| (i as u32, format!("{}#{}", spec.module, spec.name)))
  }

  pub(crate) fn assign_globals(&mut self, mut base_global: u32) {
    if self.is_component && self.is_wasi && self.world == WasiWorld::Http {
      if self.is_http_streaming {
        self.http_stream_globals = Some(HttpStreamGlobals {
          stream_obj: base_global,
          active: base_global + 1,
          in_stream: base_global + 2,
          in_body: base_global + 3,
        });
        base_global += 4;
      }
      if self.uses_http_response_stream {
        self.http_out_stream_globals = Some(HttpResponseStreamGlobals {
          resp_outparam: base_global,
          is_head_req: base_global + 1,
          committed: base_global + 2,
          next_writer_seq: base_global + 3,
          active_writer_seq: base_global + 4,
          active_out_stream: base_global + 5,
          active_suppress_body: base_global + 6,
          write_failed: base_global + 7,
        });
      }
    }
  }

  pub(crate) fn extra_i32_globals_count(&self) -> u32 {
    let req_stream = if self.http_stream_globals.is_some() { 4 } else { 0 };
    let resp_stream = if self.http_out_stream_globals.is_some() { 8 } else { 0 };
    req_stream + resp_stream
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
    let mut fn_names_out: Vec<(u32, String)> = Vec::new();
    let mut reg_fn = |name: String, params: Vec<ValType>, results: Vec<ValType>| -> u32 {
      let idx = next_idx;
      next_idx += 1;
      let sig = intern_wasm_sig(type_sec, sig_cache, params, results);
      func_sec.function(sig);
      fn_names_out.push((idx, name));
      idx
    };

    if self.is_component || self.needs_utf8_validator {
      self.fn_utf8_valid = Some(reg_fn("$utf8_valid".into(), vec![ValType::I32, ValType::I32], vec![ValType::I32]));
    }
    if !self.is_component {
      let uses_preview1_fs = self.uses_preview1_fs_read || self.uses_preview1_fs_write || self.uses_preview1_fs_read_dir;
      if self.uses_preview1_args || self.uses_preview1_env || uses_preview1_fs {
        self.fn_cabi_free = Some(reg_fn("$cabi_free".into(), vec![ValType::I32, ValType::I32], vec![]));
        self.fn_cabi_realloc = Some(reg_fn(
          "$cabi_realloc".into(),
          vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
      }
      if self.uses_preview1_args {
        self.fn_cli_get_args = Some(reg_fn("$preview1_get_args".into(), vec![], vec![ValType::I32]));
      }
      if self.uses_preview1_env {
        self.fn_cli_get_env = Some(reg_fn("$preview1_get_env".into(), vec![ValType::I32], vec![ValType::I32]));
      }
      if uses_preview1_fs {
        self.fn_preview1_open_path = Some(reg_fn(
          "$preview1_open_path".into(),
          vec![ValType::I32, ValType::I32, ValType::I64],
          vec![ValType::I32],
        ));
      }
      if self.uses_preview1_fs_read {
        self.fn_fs_read_text = Some(reg_fn("$preview1_fs_read_text".into(), vec![ValType::I32], vec![ValType::I32]));
        self.fn_fs_read_bytes = Some(reg_fn("$preview1_fs_read_bytes".into(), vec![ValType::I32], vec![ValType::I32]));
      }
      if self.uses_preview1_fs_write {
        self.fn_fs_write_bytes = Some(reg_fn(
          "$preview1_fs_write_bytes".into(),
          vec![ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
      }
      if self.uses_preview1_fs_read_dir {
        self.fn_fs_read_dir = Some(reg_fn(
          "$preview1_fs_read_dir".into(),
          vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
      }
      self.function_names.extend(fn_names_out);
      return Ok(next_idx);
    }

    // Component adapters share allocation and byte-copy helpers.
    self.fn_cabi_free = Some(reg_fn("$cabi_free".into(), vec![ValType::I32, ValType::I32], vec![]));
    self.fn_cabi_realloc = Some(reg_fn(
      "cabi_realloc".into(),
      vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
      vec![ValType::I32],
    ));
    self.fn_str_from_cabi = Some(reg_fn(
      "$str_from_cabi".into(),
      vec![ValType::I32, ValType::I32],
      vec![ValType::I32],
    ));
    self.fn_buf_from_cabi = Some(reg_fn(
      "$buf_from_cabi".into(),
      vec![ValType::I32, ValType::I32],
      vec![ValType::I32],
    ));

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
    for (di, dt) in drop_order.into_iter().enumerate() {
      let idx = reg_fn(format!("$cabi_drop_mem_{di}"), vec![ValType::I32], vec![]);
      self.cabi_drop_fns.insert(dt, idx);
    }

    // Register WASI 0.3.1 CLI / FS helpers.
    if self.is_wasi && self.world == WasiWorld::Command {
      if self.uses_stdout {
        self.fn_cli_write_stdout = Some(reg_fn("$wasi_03_write_stdout".into(), vec![ValType::I32, ValType::I32], vec![]));
      }
      if self.uses_stderr {
        self.fn_cli_write_stderr = Some(reg_fn("$wasi_03_write_stderr".into(), vec![ValType::I32, ValType::I32], vec![]));
      }
      if self.uses_args {
        self.fn_cli_get_args = Some(reg_fn("$wasi_03_get_args".into(), vec![], vec![ValType::I32]));
      }
      if self.uses_env {
        self.fn_cli_get_env = Some(reg_fn("$wasi_03_get_env".into(), vec![ValType::I32], vec![ValType::I32]));
      }
      if self.uses_env_map {
        self.fn_cli_env_map = Some(reg_fn("$wasi_03_env_map".into(), vec![], vec![ValType::I32]));
      }
      if self.uses_random {
        self.fn_wasi_random_bytes = Some(reg_fn(
          "$wasi_03_random_bytes".into(),
          vec![ValType::F64, ValType::I32],
          vec![ValType::I32],
        ));
      }
      if self.uses_wait {
        self.fn_wasi_wait = Some(reg_fn("$wasi_03_wait".into(), vec![ValType::F64, ValType::I32], vec![ValType::I32]));
      }
      if self.uses_stdin {
        self.fn_cli_read_stdin = Some(reg_fn("$wasi_03_read_stdin".into(), vec![], vec![ValType::I32]));
      }
      if self.uses_stdin_line {
        self.fn_cli_read_stdin_line = Some(reg_fn("$wasi_03_read_stdin_line".into(), vec![], vec![ValType::I32]));
      }
      if self.uses_any_wasi_03_fs() {
        self.fn_fs_route_path = Some(reg_fn(
          "$wasi_03_fs_route_path".into(),
          vec![ValType::I32, ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
        self.fn_fs_select_preopen = Some(reg_fn(
          "$wasi_03_fs_select_preopen".into(),
          vec![ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
        if self.uses_fs_read || self.uses_fs_write || self.uses_fs_read_dir {
          self.fn_fs_open_at = Some(reg_fn(
            "$wasi_03_fs_open_at".into(),
            vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
          ));
        }
        if self.uses_fs_read {
          self.fn_fs_read_raw = Some(reg_fn(
            "$wasi_03_fs_read_raw".into(),
            vec![ValType::I32, ValType::I32],
            vec![ValType::I32],
          ));
          self.fn_fs_read_text = Some(reg_fn("$wasi_03_fs_read_text".into(), vec![ValType::I32], vec![ValType::I32]));
          self.fn_fs_read_bytes = Some(reg_fn("$wasi_03_fs_read_bytes".into(), vec![ValType::I32], vec![ValType::I32]));
        }
        if self.uses_fs_write {
          self.fn_fs_write_bytes = Some(reg_fn(
            "$wasi_03_fs_write_bytes".into(),
            vec![ValType::I32, ValType::I32],
            vec![ValType::I32],
          ));
        }
        if self.uses_fs_read_dir {
          self.fn_fs_read_dir = Some(reg_fn(
            "$wasi_03_fs_read_dir".into(),
            vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
          ));
        }
        if self.uses_fs_exists || self.uses_fs_create_dir_all {
          self.fn_fs_stat_at = Some(reg_fn(
            "$wasi_03_fs_stat_at".into(),
            vec![ValType::I32, ValType::I32, ValType::I32],
            vec![ValType::I32],
          ));
        }
        if self.uses_fs_exists {
          self.fn_fs_exists = Some(reg_fn("$wasi_03_fs_exists".into(), vec![ValType::I32], vec![ValType::I32]));
        }
        if self.uses_fs_create_dir_all {
          self.fn_fs_create_dir_all = Some(reg_fn("$wasi_03_fs_create_dir_all".into(), vec![ValType::I32], vec![ValType::I32]));
        }
        if self.uses_fs_remove_file {
          self.fn_fs_remove_file = Some(reg_fn("$wasi_03_fs_remove_file".into(), vec![ValType::I32], vec![ValType::I32]));
        }
        if self.uses_fs_rename {
          self.fn_fs_rename = Some(reg_fn(
            "$wasi_03_fs_rename".into(),
            vec![ValType::I32, ValType::I32],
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
        reg_fn("[async-lift-stackful]wasi:cli/run@0.3.1#run".into(), vec![], vec![])
      } else {
        reg_fn("wasi:cli/run@0.3.1#run".into(), vec![], vec![ValType::I32])
      };
      self.fn_wasi_cli_run = Some((run_idx, info.func_idx, entry_ret_is_heap, is_async));
    }

    // Register WASI HTTP 0.2.12 helpers & handler export.
    if self.is_wasi && self.world == WasiWorld::Http {
      self.fn_http_write_all = Some(reg_fn(
        "$http_write_all".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![ValType::I32],
      ));
      self.fn_http_send_plain = Some(reg_fn(
        "$http_send_plain".into(),
        vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        vec![],
      ));
      if self.uses_http_response_stream {
        self.fn_http_stream_write_chunk = Some(reg_fn(
          "$http_stream_write_chunk".into(),
          vec![ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
        self.fn_http_stream_response = Some(reg_fn(
          "$http_stream_response".into(),
          vec![ValType::F64, ValType::I32, ValType::I32],
          vec![ValType::I32],
        ));
      }
      if self.uses_stdout {
        self.fn_cli_write_stdout = Some(reg_fn("$http_02_write_stdout".into(), vec![ValType::I32, ValType::I32], vec![]));
      }
      if self.uses_stderr {
        self.fn_cli_write_stderr = Some(reg_fn("$http_02_write_stderr".into(), vec![ValType::I32, ValType::I32], vec![]));
      }
      if self.uses_env {
        self.fn_cli_get_env = Some(reg_fn("$http_02_get_env".into(), vec![ValType::I32], vec![ValType::I32]));
      }
      if self.uses_env_map {
        self.fn_cli_env_map = Some(reg_fn("$http_02_env_map".into(), vec![], vec![ValType::I32]));
      }
      if self.uses_random {
        self.fn_wasi_random_bytes = Some(reg_fn(
          "$http_02_random_bytes".into(),
          vec![ValType::F64, ValType::I32],
          vec![ValType::I32],
        ));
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
        .ok_or_else(|| PerceusCodegenError::new(&entry_owner, "E_WASI_HTTP: HTTP handler entry function was not compiled"))?;
      let _ = validate_http_entry_signature(&entry_owner, entry_pf)?;
      let info = &user_fn_map[&(entry_ns.clone(), entry_def.clone())];
      let handle_sym = format!("{}#handle", self.wasi_version.interface("wasi:http/incoming-handler"));
      let handle_idx = reg_fn(handle_sym, vec![ValType::I32, ValType::I32], vec![]);
      self.fn_http_handle = Some((handle_idx, info.func_idx));
    }

    // Register Canonical ABI `defwasm-export` adapters + `cabi_post_*` / stream `[step, entry, callback]`.
    for i in 0..self.export_adapters.len() {
      let emitted_sym = self.export_adapters[i].emitted_symbol.clone();
      if self.export_adapters[i].stream_consumer.is_some() {
        let cb_sym = self.export_adapters[i]
          .stream_consumer
          .as_ref()
          .expect("stream consumer")
          .callback_symbol
          .clone();
        let step_idx = reg_fn(
          format!("{emitted_sym}$stream_step"),
          vec![ValType::I32, ValType::I32],
          vec![ValType::I32],
        );
        let entry_idx = reg_fn(emitted_sym, vec![ValType::I32], vec![ValType::I32]);
        let cb_idx = reg_fn(cb_sym, vec![ValType::I32, ValType::I32, ValType::I32], vec![ValType::I32]);
        self.export_adapters[i].adapter_func_idx = entry_idx;
        let sc = self.export_adapters[i].stream_consumer.as_mut().expect("stream consumer");
        sc.step_func_idx = step_idx;
        sc.callback_func_idx = cb_idx;
      } else {
        let (wasm_params, wasm_results) = cabi_export_wasm_sig(&self.export_adapters[i]);
        let adapter_idx = reg_fn(emitted_sym, wasm_params, wasm_results.clone());
        self.export_adapters[i].adapter_func_idx = adapter_idx;
        if let Some(post_sym) = self.export_adapters[i].post_return_symbol.clone() {
          let post_idx = reg_fn(post_sym, wasm_results, vec![]);
          self.export_adapters[i].post_return_func_idx = Some(post_idx);
        }
      }
    }

    self.function_names.extend(fn_names_out);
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
      if self.uses_env_map {
        code_sec.function(&self.build_wasi_env_map_fn(env.import_offset, "wasi:cli/environment@0.3.1"));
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
      if self.uses_stdin_line {
        code_sec.function(&self.build_wasi_03_read_stdin_line_fn(env));
      }
      if self.uses_any_wasi_03_fs() {
        code_sec.function(&build_wasi_03_route_path_fn());
        code_sec.function(&self.build_wasi_03_select_preopen_fn());
        if self.uses_fs_read || self.uses_fs_write || self.uses_fs_read_dir {
          code_sec.function(&self.build_wasi_03_open_at_fn());
        }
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
        if self.uses_fs_exists || self.uses_fs_create_dir_all {
          code_sec.function(&self.build_wasi_03_fs_stat_at_fn());
        }
        if self.uses_fs_exists {
          code_sec.function(&self.build_wasi_03_fs_exists_fn(env));
        }
        if self.uses_fs_create_dir_all {
          code_sec.function(&self.build_wasi_03_fs_create_dir_all_fn(env));
        }
        if self.uses_fs_remove_file {
          code_sec.function(&self.build_wasi_03_fs_remove_file_fn(env));
        }
        if self.uses_fs_rename {
          code_sec.function(&self.build_wasi_03_fs_rename_fn(env));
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
      if self.uses_http_response_stream {
        code_sec.function(&self.build_http_stream_write_chunk_fn(env));
        code_sec.function(&self.build_http_stream_response_fn(env, type_sec, sig_cache));
      }
      if self.uses_stdout {
        code_sec.function(&self.build_http_02_stdio_write_fn("stdout"));
      }
      if self.uses_stderr {
        code_sec.function(&self.build_http_02_stdio_write_fn("stderr"));
      }
      if self.uses_env {
        let env_iface = self.wasi_version.interface("wasi:cli/environment");
        code_sec.function(&self.build_wasi_get_env_fn(env.import_offset, &env_iface));
      }
      if self.uses_env_map {
        let env_iface = self.wasi_version.interface("wasi:cli/environment");
        code_sec.function(&self.build_wasi_env_map_fn(env.import_offset, &env_iface));
      }
      if self.uses_random {
        let random_iface = self.wasi_version.interface("wasi:random/random");
        code_sec.function(&self.build_wasi_random_bytes_fn(env.import_offset, &random_iface));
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
      let sym = format!("{}#handle", self.wasi_version.interface("wasi:http/incoming-handler"));
      if exported_names.insert(sym.clone()) {
        export_sec.export(&sym, ExportKind::Func, handle_idx);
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
    WasiWorld::Command => {
      if plan.import_adapters.is_empty() {
        calcit_bindgen::package_wasi_command(&bytes).map_err(|e| PerceusCodegenError::new("package_wasi_command", e))
      } else {
        let mut custom_imports: Vec<&CabiImportAdapter> = plan.import_adapters.values().collect();
        custom_imports.sort_by(|a, b| (&a.module, &a.symbol).cmp(&(&b.module, &b.symbol)));
        crate::wit_world::package_wasi_command_with_custom_imports(bytes, &custom_imports)
          .map_err(|e| PerceusCodegenError::new("package_wasi_command", e))
      }
    }
    WasiWorld::Http => {
      let mut custom_imports: Vec<&CabiImportAdapter> = plan.import_adapters.values().collect();
      custom_imports.sort_by(|a, b| (&a.module, &a.symbol).cmp(&(&b.module, &b.symbol)));
      let mut custom_exports: Vec<&CabiExportAdapter> = plan.export_adapters.iter().collect();
      custom_exports.sort_by(|a, b| (&a.interface, &a.raw_symbol).cmp(&(&b.interface, &b.raw_symbol)));
      crate::http_outgoing::package_wasi_http_component(bytes, &custom_imports, &custom_exports, options.wasi_version)
        .map_err(|e| PerceusCodegenError::new("package_wasi_http_component", e))
    }
    WasiWorld::Realtime => {
      crate::realtime_server::package_realtime_component(bytes).map_err(|e| PerceusCodegenError::new("package_wasi_realtime", e))
    }
    WasiWorld::Component => {
      let mut custom_imports: Vec<&CabiImportAdapter> = plan.import_adapters.values().collect();
      custom_imports.sort_by(|a, b| (&a.module, &a.symbol).cmp(&(&b.module, &b.symbol)));
      let mut custom_exports: Vec<&CabiExportAdapter> = plan.export_adapters.iter().collect();
      custom_exports.sort_by(|a, b| (&a.interface, &a.raw_symbol).cmp(&(&b.interface, &b.raw_symbol)));
      crate::wit_world::package_standalone_component(bytes, &custom_imports, &custom_exports)
        .map_err(|e| PerceusCodegenError::new("package_wasi_component", e))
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
