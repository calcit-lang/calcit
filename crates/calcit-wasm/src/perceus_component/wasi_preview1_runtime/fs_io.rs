//! WASI Preview 1 file read and write runtime helpers.

use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction};

use crate::perceus_codegen::{
  CompileEnv, DESC_BUFFER, DESC_STRING, FN_ALLOC, FN_RC_DROP, FN_STR_FROM_RODATA, FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG,
  MIN_ALLOC_BYTES, mem_f64, mem_i32,
};

use super::super::{ComponentModulePlan, FS_READ_BYTES_ERR_MSG, FS_READ_ERR_MSG, FS_WRITE_ERR_MSG, RawFnBuilder, WASI_TEXT_FILE_LIMIT};

impl ComponentModulePlan {
  /// WASI Preview 1 `FsPath .read-text` / `.read-bytes` (consumes `fspath_ptr`, returns `Result<String|Buffer, String>`).
  pub(in crate::perceus_component) fn build_preview1_fs_read_fn(&self, env: &CompileEnv<'_>, as_text: bool) -> Function {
    let open_idx = self.fn_preview1_open_path.expect("preview1_open_path");
    let filestat_idx = self.preview1_fd_filestat_get_idx.expect("fd_filestat_get");
    let read_idx = self.preview1_fd_read_idx.expect("fd_read");
    let close_idx = self.preview1_fd_close_idx.expect("fd_close");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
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
    let desc_kind = if as_text { DESC_STRING } else { DESC_BUFFER };

    let mut b = RawFnBuilder::new(1);
    let path_str = b.i32();
    let fd = b.i32();
    let scratch = b.i32();
    let iov = b.i32();
    let nread_ptr = b.i32();
    let size_i64 = b.i64();
    let file_size = b.i32();
    let aligned = b.i32();
    let size_tag = b.i32();
    let payload = b.i32();
    let offset = b.i32();
    let rem = b.i32();
    let read_now = b.i32();
    let read_ok = b.i32();
    let ok_flag = b.i32();
    let err_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::LocalGet(path_str),
      Instruction::I32Const(0),
      Instruction::I64Const((1_i64 << 1) | (1_i64 << 21)),
      Instruction::Call(open_idx),
      Instruction::LocalSet(fd),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::I32Const(0),
      Instruction::LocalSet(payload),
      Instruction::LocalGet(fd),
      Instruction::I32Const(0),
      Instruction::I32GeS,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(80),
      Instruction::Call(realloc_idx),
      Instruction::LocalTee(scratch),
      Instruction::I32Const(64),
      Instruction::I32Add,
      Instruction::LocalTee(iov),
      Instruction::I32Const(8),
      Instruction::I32Add,
      Instruction::LocalSet(nread_ptr),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(scratch),
      Instruction::Call(filestat_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(scratch),
      Instruction::I64Load(mem_f64(32)),
      Instruction::LocalTee(size_i64),
      Instruction::I64Const(i64::from(WASI_TEXT_FILE_LIMIT)),
      Instruction::I64LeU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(size_i64),
      Instruction::I32WrapI64,
      Instruction::LocalTee(file_size),
      Instruction::I32Const(12 + 7),
      Instruction::I32Add,
      Instruction::I32Const(!7),
      Instruction::I32And,
      Instruction::LocalTee(aligned),
      Instruction::I32Const(MIN_ALLOC_BYTES),
      Instruction::I32LtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(MIN_ALLOC_BYTES),
      Instruction::LocalSet(aligned),
      Instruction::End,
      Instruction::LocalGet(aligned),
      Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
      Instruction::LocalGet(aligned),
      Instruction::I32Const(FREE_LIST_MAX_BYTES),
      Instruction::I32LtU,
      Instruction::Select,
      Instruction::LocalSet(size_tag),
      Instruction::LocalGet(aligned),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(payload),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(payload),
      Instruction::LocalGet(size_tag),
      Instruction::I32Const(16),
      Instruction::I32Shl,
      Instruction::I32Const(desc_kind),
      Instruction::I32Or,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(payload),
      Instruction::LocalGet(file_size),
      Instruction::I32Store(mem_i32(8)),
      Instruction::I32Const(0),
      Instruction::LocalSet(offset),
      Instruction::I32Const(1),
      Instruction::LocalSet(read_ok),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(file_size),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(file_size),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::LocalSet(rem),
      Instruction::LocalGet(iov),
      Instruction::LocalGet(payload),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(offset),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(iov),
      Instruction::LocalGet(rem),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(iov),
      Instruction::I32Const(1),
      Instruction::LocalGet(nread_ptr),
      Instruction::Call(read_idx),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(read_ok),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(nread_ptr),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalTee(read_now),
      Instruction::I32Eqz,
      Instruction::LocalGet(read_now),
      Instruction::LocalGet(rem),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(read_ok),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(read_now),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(read_ok),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(fd),
      Instruction::Call(close_idx),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::LocalGet(scratch),
      Instruction::I32Const(80),
      Instruction::Call(free_idx),
    ]);

    if as_text {
      let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
      b.extend([
        Instruction::LocalGet(ok_flag),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(payload),
        Instruction::I32Const(12),
        Instruction::I32Add,
        Instruction::LocalGet(file_size),
        Instruction::Call(utf8_idx),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(0),
        Instruction::LocalSet(ok_flag),
        Instruction::End,
        Instruction::End,
      ]);
    }

    b.extend([
      Instruction::LocalGet(ok_flag),
      Instruction::I32Eqz,
      Instruction::LocalGet(payload),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(payload),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(0),
      Instruction::LocalSet(payload),
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_layout.kind_and_size),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload),
      Instruction::I32Store(mem_i32(16)),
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
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// WASI Preview 1 `FsPath .write-text!` / `.write-bytes!` (consumes `fspath_ptr` & `payload_ptr`, returns `Result<Unit, String>`).
  pub(in crate::perceus_component) fn build_preview1_fs_write_fn(&self, env: &CompileEnv<'_>) -> Function {
    let open_idx = self.fn_preview1_open_path.expect("preview1_open_path");
    let fd_write_idx = 0u32;
    let close_idx = self.preview1_fd_close_idx.expect("fd_close");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let (err_ro_addr, err_ro_len) = env.registry.lookup_string(FS_WRITE_ERR_MSG);
    let res_layout = self.res_unit_string_layout.as_ref().expect("Result<Unit, String>");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    let mut b = RawFnBuilder::new(2);
    let path_str = b.i32();
    let length = b.i32();
    let fd = b.i32();
    let iov = b.i32();
    let offset = b.i32();
    let rem = b.i32();
    let written = b.i32();
    let write_ok = b.i32();
    let ok_flag = b.i32();
    let err_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::LocalGet(1),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(length),
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
      Instruction::I32LeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(16),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(iov),
      Instruction::LocalGet(path_str),
      Instruction::I32Const(9),          // OFLAGS_CREAT | OFLAGS_TRUNC
      Instruction::I64Const(1_i64 << 6), // RIGHTS_FD_WRITE
      Instruction::Call(open_idx),
      Instruction::LocalTee(fd),
      Instruction::I32Const(0),
      Instruction::I32GeS,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(offset),
      Instruction::I32Const(1),
      Instruction::LocalSet(write_ok),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(offset),
      Instruction::LocalGet(length),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(length),
      Instruction::LocalGet(offset),
      Instruction::I32Sub,
      Instruction::LocalSet(rem),
      Instruction::LocalGet(iov),
      Instruction::LocalGet(1),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(offset),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(iov),
      Instruction::LocalGet(rem),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(iov),
      Instruction::I32Const(1),
      Instruction::LocalGet(iov),
      Instruction::I32Const(8),
      Instruction::I32Add,
      Instruction::Call(fd_write_idx),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(write_ok),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(iov),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(written),
      Instruction::I32Eqz,
      Instruction::LocalGet(written),
      Instruction::LocalGet(rem),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(write_ok),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(offset),
      Instruction::LocalGet(written),
      Instruction::I32Add,
      Instruction::LocalSet(offset),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(fd),
      Instruction::Call(close_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(write_ok),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(iov),
      Instruction::I32Const(16),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_layout.kind_and_size),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(16)),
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
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }
}
