use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  DESC_LIST_HEAP, DESC_MAP_HH, FN_ALLOC, FN_LIST_PREPARE_APPEND, FN_MAP_PREPARE_INSERT, FN_RC_DROP, mem_i32, mem_u8,
};

use super::super::{ComponentModulePlan, RawFnBuilder, WASI_GUEST_PATH_LIMIT, WASI_PREOPEN_NAME_LIMIT};

impl ComponentModulePlan {
  /// Write `(ptr, len)` to WASI 0.3.1 `wasi:cli/{stdout,stderr}@0.3.1`.
  pub(in super::super) fn build_wasi_03_stdio_write_fn(&self, iface: &str) -> Function {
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

  /// Write `(ptr, len)` to WASI 0.2 `wasi:cli/{stdout,stderr}@0.2.<patch>` (used in `--world http`).
  pub(in super::super) fn build_http_02_stdio_write_fn(&self, iface: &str) -> Function {
    let cli_iface = self.wasi_version.interface(&format!("wasi:cli/{iface}"));
    let io_s = self.wasi_version.interface("wasi:io/streams");
    let get_stream = self.imp(&cli_iface, &format!("get-{iface}"));
    let drop_stream = self.imp(&io_s, "[resource-drop]output-stream");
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
  pub(in super::super) fn build_wasi_03_get_args_fn(&self, import_offset: u32) -> Function {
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
  pub(in super::super) fn build_wasi_get_env_fn(&self, import_offset: u32, env_module: &str) -> Function {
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

  /// `env-map() -> Map<String, String>` (frees all CABI pairs).
  pub(in super::super) fn build_wasi_env_map_fn(&self, import_offset: u32, env_module: &str) -> Function {
    let get_env_idx = self.imp(env_module, "get-environment");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");

    let mut b = RawFnBuilder::new(0);
    let retptr = b.i32();
    let entries = b.i32();
    let count = b.i32();
    let idx = b.i32();
    let entry = b.i32();
    let k_ptr = b.i32();
    let k_len = b.i32();
    let v_ptr = b.i32();
    let v_len = b.i32();
    let key_str = b.i32();
    let val_str = b.i32();
    let map_ptr = b.i32();
    let slot = b.i32();

    b.extend([
      // Allocate empty Perceus DESC_MAP_HH (16 bytes).
      Instruction::I32Const(16),
      Instruction::Call(import_offset + FN_ALLOC),
      Instruction::LocalTee(map_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(map_ptr),
      Instruction::I32Const((16 << 16) | DESC_MAP_HH),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(map_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(map_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(12)),
      // Call wasi:cli/environment#get-environment(retptr).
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
      Instruction::LocalGet(k_ptr),
      Instruction::LocalGet(k_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(key_str),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(val_str),
      Instruction::LocalGet(k_ptr),
      Instruction::LocalGet(k_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(v_ptr),
      Instruction::LocalGet(v_len),
      Instruction::Call(free_idx),
      // Insert (key_str, val_str) into map_ptr.
      Instruction::LocalGet(map_ptr),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(slot),
      Instruction::LocalGet(map_ptr),
      Instruction::I32Const(DESC_MAP_HH),
      Instruction::I32Const(0),
      Instruction::Call(import_offset + FN_MAP_PREPARE_INSERT),
      Instruction::LocalTee(map_ptr),
      Instruction::LocalGet(slot),
      Instruction::I32Const(4),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalTee(slot),
      Instruction::LocalGet(key_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(slot),
      Instruction::LocalGet(val_str),
      Instruction::I32Store(mem_i32(24)),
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
      Instruction::LocalGet(map_ptr),
    ]);
    b.finish()
  }

  pub(in super::super) fn build_wasi_03_cli_run_fn(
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
pub(in super::super) fn build_wasi_03_route_path_fn() -> Function {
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
