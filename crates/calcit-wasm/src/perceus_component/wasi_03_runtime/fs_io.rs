use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{CompileEnv, FN_ALLOC, FN_RC_DROP, FN_STR_FROM_RODATA, mem_i32, mem_u8};

use super::super::{
  ComponentModulePlan, FS_READ_BYTES_ERR_MSG, FS_READ_ERR_MSG, FS_WRITE_ERR_MSG, RawFnBuilder, WASI_PREOPEN_FD_LIMIT,
  WASI_TEXT_FILE_LIMIT,
};

impl ComponentModulePlan {
  /// Select longest matching WASI 0.3.1 preopen directory for Perceus `path_str`.
  pub(in super::super) fn build_wasi_03_select_preopen_fn(&self) -> Function {
    let get_dirs = self.imp("wasi:filesystem/preopens@0.3.1", "get-directories");
    let drop_desc = self.imp("wasi:filesystem/types@0.3.1", "[resource-drop]descriptor");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let route_idx = self.fn_fs_route_path.expect("route_path");

    // params: 0 = Perceus path_str (DESC_STRING), 1 = 12-byte out `{fd, rel_ptr, rel_len}`
    let mut b = RawFnBuilder::new(2);
    let retptr = b.i32();
    let entries = b.i32();
    let count = b.i32();
    let index = b.i32();
    let entry = b.i32();
    let candidate = b.i32();
    let best_offset = b.i32();
    let best_index = b.i32();
    let path_len = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(retptr),
      Instruction::LocalGet(retptr),
      Instruction::Call(get_dirs),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(entries),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(count),
      Instruction::LocalGet(retptr),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::I32Const(-1),
      Instruction::LocalSet(best_offset),
      Instruction::I32Const(-1),
      Instruction::LocalSet(best_index),
      Instruction::LocalGet(1),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(1),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(1),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(count),
      Instruction::I32Const(WASI_PREOPEN_FD_LIMIT),
      Instruction::I32LeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(index),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(index),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(index),
      Instruction::I32Const(12),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalSet(entry),
      Instruction::LocalGet(0),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::Call(route_idx),
      Instruction::LocalTee(candidate),
      Instruction::LocalGet(best_offset),
      Instruction::I32GtS,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(candidate),
      Instruction::LocalSet(best_offset),
      Instruction::LocalGet(index),
      Instruction::LocalSet(best_index),
      Instruction::End,
      Instruction::LocalGet(index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(index),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::LocalSet(index),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(index),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(index),
      Instruction::I32Const(12),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalSet(entry),
      Instruction::LocalGet(index),
      Instruction::LocalGet(best_index),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(0)),
      Instruction::I32Store(mem_i32(0)),
      Instruction::Else,
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::End,
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::Call(free_idx),
      Instruction::LocalGet(index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(index),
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
      Instruction::I32Const(12),
      Instruction::I32Mul,
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(best_index),
      Instruction::I32Const(0),
      Instruction::I32LtS,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_len),
      Instruction::LocalGet(1),
      Instruction::LocalGet(0),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(best_offset),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(1),
      Instruction::LocalGet(path_len),
      Instruction::LocalGet(best_offset),
      Instruction::I32Sub,
      Instruction::I32Store(mem_i32(8)),
      Instruction::I32Const(1),
    ]);
    b.finish()
  }

  /// Open a file relative to a selected WASI 0.3.1 preopen descriptor.
  pub(in super::super) fn build_wasi_03_open_at_fn(&self) -> Function {
    let select_idx = self.fn_fs_select_preopen.expect("select_preopen");
    let open_idx = self.imp("wasi:filesystem/types@0.3.1", "[async-lower][method]descriptor.open-at");
    let drop_desc = self.imp("wasi:filesystem/types@0.3.1", "[resource-drop]descriptor");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let sub_drop = self.imp("$root", "[subtask-drop]");

    // params: 0 = path_str, 1 = open_flags, 2 = desc_flags, 3 = 12-byte out
    let mut b = RawFnBuilder::new(4);
    let params = b.i32();
    let result = b.i32();
    let event = b.i32();
    let status = b.i32();
    let subtask = b.i32();
    let ws = b.i32();
    let completed = b.i32();
    let success = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::LocalGet(3),
      Instruction::Call(select_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      // An exact match on a named preopen produces `rel_len == 0`:
      // reject it for file opens, and open `"."` for directory opens (`open_flags & 2 != 0`).
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Eqz,
      Instruction::LocalGet(1),
      Instruction::I32Const(2),
      Instruction::I32And,
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
    ]);
    for (sz, align, loc) in [(24, 4, params), (32, 4, result), (8, 8, event)] {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(align),
        Instruction::I32Const(sz),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(loc),
      ]);
    }
    b.extend([
      Instruction::LocalGet(params),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(0)),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(params),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(params),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Store8(mem_u8(20)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(params),
      Instruction::I32Const(20),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(params),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(12)),
      Instruction::Else,
      Instruction::LocalGet(params),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Store(mem_i32(12)),
      Instruction::End,
      Instruction::LocalGet(params),
      Instruction::LocalGet(1),
      Instruction::I32Store8(mem_u8(16)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(2),
      Instruction::I32Store8(mem_u8(17)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(result),
      Instruction::Call(open_idx),
      Instruction::LocalTee(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(subtask),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::LocalGet(subtask),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::I32Const(0),
      Instruction::LocalSet(completed),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(1),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(subtask),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(completed),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::BrIf(1),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(subtask),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::LocalGet(subtask),
      Instruction::Call(sub_drop),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::Else,
      Instruction::LocalGet(status),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::LocalSet(completed),
      Instruction::End,
      Instruction::LocalGet(3),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::I32Const(0),
      Instruction::LocalSet(success),
      Instruction::LocalGet(completed),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(3),
      Instruction::LocalGet(result),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Store(mem_i32(0)),
      Instruction::I32Const(1),
      Instruction::LocalSet(success),
      Instruction::Else,
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Const(36),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(8)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(result),
      Instruction::I32Load(mem_i32(12)),
      Instruction::LocalGet(result),
      Instruction::I32Load(mem_i32(16)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(params),
      Instruction::I32Const(24),
      Instruction::Call(free_idx),
      Instruction::LocalGet(result),
      Instruction::I32Const(32),
      Instruction::Call(free_idx),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(success),
    ]);
    b.finish()
  }

  /// `$wasi_fs_read_raw(path_str: i32, out_triple: i32) -> i32` (`1` = success, `out_triple = {ptr, len, cap}`).
  pub(in super::super) fn build_wasi_03_fs_read_raw_fn(&self) -> Function {
    let ft = "wasi:filesystem/types@0.3.1";
    let mut b = RawFnBuilder::new(2);
    self.emit_wasi_03_stream_read_body(
      &mut b,
      true,
      self.fn_fs_open_at,
      Some(self.imp(ft, "[resource-drop]descriptor")),
      self.imp(ft, "[method]descriptor.read-via-stream"),
      self.imp(ft, "[async-lower][stream-read-0][method]descriptor.read-via-stream"),
      self.imp(ft, "[stream-drop-readable-0][method]descriptor.read-via-stream"),
      self.imp(ft, "[future-read-1][method]descriptor.read-via-stream"),
      self.imp(ft, "[future-drop-readable-1][method]descriptor.read-via-stream"),
    );
    b.finish()
  }

  /// `FsPath .read-text` / `.read-bytes` (consumes `fspath_ptr`, returns `Result<String|Buffer, String>`).
  pub(in super::super) fn build_wasi_03_fs_read_result_fn(&self, env: &CompileEnv<'_>, as_text: bool) -> Function {
    let read_raw = self.fn_fs_read_raw.expect("fs_read_raw");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let copy_idx = if as_text {
      self.fn_str_from_cabi.expect("str_from_cabi")
    } else {
      self.fn_buf_from_cabi.expect("buf_from_cabi")
    };
    let (err_ro_addr, err_ro_len) = env
      .registry
      .lookup_string(if as_text { FS_READ_ERR_MSG } else { FS_READ_BYTES_ERR_MSG });
    let res_layout = if as_text {
      self.res_string_string_layout.as_ref().expect("Result<String, String>")
    } else {
      self.res_buffer_string_layout.as_ref().expect("Result<Buffer, String>")
    };
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let ok_off = 16u64;
    let err_off = 16u64;
    let res_hdr = res_layout.kind_and_size;

    // param 0: fspath_ptr (consumed)
    let mut b = RawFnBuilder::new(1);
    let path_str = b.i32();
    let triple = b.i32();
    let ok_flag = b.i32();
    let d_ptr = b.i32();
    let d_len = b.i32();
    let d_cap = b.i32();
    let payload = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(triple),
      Instruction::LocalGet(path_str),
      Instruction::LocalGet(triple),
      Instruction::Call(read_raw),
      Instruction::LocalSet(ok_flag),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(triple),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(d_ptr),
      Instruction::LocalGet(triple),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(d_len),
      Instruction::LocalGet(triple),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(d_cap),
      Instruction::LocalGet(triple),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
    ]);

    if as_text {
      b.extend([
        Instruction::LocalGet(ok_flag),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(d_ptr),
        Instruction::LocalGet(d_len),
        Instruction::Call(utf8_idx),
        Instruction::If(BlockType::Empty),
        Instruction::Else,
        Instruction::LocalGet(d_ptr),
        Instruction::LocalGet(d_cap),
        Instruction::Call(free_idx),
        Instruction::I32Const(0),
        Instruction::LocalSet(ok_flag),
        Instruction::End,
        Instruction::End,
      ]);
    }

    b.extend([
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_len),
      Instruction::Call(copy_idx),
      Instruction::LocalSet(payload),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_cap),
      Instruction::Call(free_idx),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload),
      Instruction::I32Store(mem_i32(ok_off)),
      Instruction::Else,
      Instruction::I32Const(err_ro_addr),
      Instruction::I32Const(err_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(payload),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload),
      Instruction::I32Store(mem_i32(err_off)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// `FsPath .write-text!` / `.write-bytes!` (consumes `fspath_ptr` & `payload_ptr`, returns `Result<Unit, String>`).
  pub(in super::super) fn build_wasi_03_fs_write_fn(&self, env: &CompileEnv<'_>) -> Function {
    let ft = "wasi:filesystem/types@0.3.1";
    let open_idx = self.fn_fs_open_at.expect("open_at");
    let drop_desc = self.imp(ft, "[resource-drop]descriptor");
    let stream_new = self.imp(ft, "[stream-new-0][method]descriptor.write-via-stream");
    let stream_write = self.imp(ft, "[stream-write-0][method]descriptor.write-via-stream");
    let stream_drop = self.imp(ft, "[stream-drop-writable-0][method]descriptor.write-via-stream");
    let write_via = self.imp(ft, "[method]descriptor.write-via-stream");
    let future_read = self.imp(ft, "[future-read-1][method]descriptor.write-via-stream");
    let future_drop = self.imp(ft, "[future-drop-readable-1][method]descriptor.write-via-stream");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let (err_ro_addr, err_ro_len) = env.registry.lookup_string(FS_WRITE_ERR_MSG);
    let res_layout = self.res_unit_string_layout.as_ref().expect("Result<Unit, String>");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let ok_off = 16u64;
    let err_off = 16u64;
    let res_hdr = res_layout.kind_and_size;

    // params: 0 = fspath_ptr (consumed), 1 = payload_ptr (DESC_STRING or DESC_BUFFER, consumed)
    let mut b = RawFnBuilder::new(2);
    let path_str = b.i32();
    let length = b.i32();
    let opened = b.i32();
    let fd = b.i32();
    let pair = b.i64();
    let reader = b.i32();
    let writer = b.i32();
    let future = b.i32();
    let ws = b.i32();
    let event = b.i32();
    let future_result = b.i32();
    let offset = b.i32();
    let requested = b.i32();
    let status = b.i32();
    let progress = b.i32();
    let valid = b.i32();
    let err_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::LocalGet(1),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(length),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
      Instruction::I32LeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(opened),
      Instruction::LocalGet(path_str),
      Instruction::I32Const(9), // create | truncate
      Instruction::I32Const(2), // descriptor-flags::write
      Instruction::LocalGet(opened),
      Instruction::Call(open_idx),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(opened),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(fd),
      Instruction::Call(stream_new),
      Instruction::LocalSet(pair),
      Instruction::LocalGet(pair),
      Instruction::I32WrapI64,
      Instruction::LocalSet(reader),
      Instruction::LocalGet(pair),
      Instruction::I64Const(32),
      Instruction::I64ShrU,
      Instruction::I32WrapI64,
      Instruction::LocalSet(writer),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(reader),
      Instruction::I64Const(0),
      Instruction::Call(write_via),
      Instruction::LocalSet(future),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(32),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(future_result),
      Instruction::I32Const(0),
      Instruction::LocalSet(offset),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(length),
      Instruction::I32GeU,
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::BrIf(1),
      Instruction::LocalGet(length),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::I32Const(64 * 1024),
      Instruction::I32LtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::LocalGet(length),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::Else,
      Instruction::I32Const(64 * 1024),
      Instruction::End,
      Instruction::LocalSet(requested),
      Instruction::LocalGet(writer),
      Instruction::LocalGet(1),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(offset),
      Instruction::I32Add,
      Instruction::LocalGet(requested),
      Instruction::Call(stream_write),
      Instruction::LocalTee(status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(writer),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(3),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(writer),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(status),
      Instruction::LocalGet(writer),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(progress),
      Instruction::I32Eqz,
      Instruction::LocalGet(progress),
      Instruction::LocalGet(requested),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(progress),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::End,
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(writer),
      Instruction::Call(stream_drop),
      Instruction::LocalGet(future),
      Instruction::LocalGet(future_result),
      Instruction::Call(future_read),
      Instruction::LocalTee(status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(4),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(future),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(status),
      Instruction::LocalGet(future),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Eqz,
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::LocalGet(valid),
      Instruction::I32And,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(length),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::LocalSet(valid),
      // Free optional `error-code::other(option<string>)` if future errored.
      Instruction::LocalGet(status),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Const(36),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(8)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(future_result),
      Instruction::I32Load(mem_i32(12)),
      Instruction::LocalGet(future_result),
      Instruction::I32Load(mem_i32(16)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(future),
      Instruction::Call(future_drop),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::LocalGet(fd),
      Instruction::Call(drop_desc),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(future_result),
      Instruction::I32Const(32),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(opened),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::End,
      // Consume both Perceus args (`fspath` + `payload`).
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      // Build Result<Unit, String>.
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(ok_off)),
      Instruction::Else,
      Instruction::I32Const(err_ro_addr),
      Instruction::I32Const(err_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(err_str),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(err_str),
      Instruction::I32Store(mem_i32(err_off)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }
}
