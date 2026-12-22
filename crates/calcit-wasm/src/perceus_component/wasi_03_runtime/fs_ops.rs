use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{CompileEnv, FN_ALLOC, FN_RC_DROP, FN_STR_FROM_RODATA, mem_i32, mem_u8};

use super::super::{ComponentModulePlan, FS_CREATE_DIR_ALL_ERR_MSG, FS_REMOVE_FILE_ERR_MSG, FS_RENAME_ERR_MSG, RawFnBuilder};

impl ComponentModulePlan {
  /// Emit wait loop for an `[async-lower]` call whose return value is in `status`.
  /// Sets `completed = 1` if the subtask completed, `0` otherwise.
  fn emit_async_subtask_wait(&self, b: &mut RawFnBuilder, status: u32, event: u32, completed: u32) {
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let sub_drop = self.imp("$root", "[subtask-drop]");
    let subtask = b.i32();
    let ws = b.i32();

    b.extend([
      Instruction::LocalGet(status),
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
    ]);
  }

  /// Free optional string inside `error-code::other(option<string>)` stored at `base + err_offset`.
  fn emit_free_error_code_other(&self, b: &mut RawFnBuilder, base: u32, err_offset: u64) {
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    b.extend([
      Instruction::LocalGet(base),
      Instruction::I32Load8U(mem_u8(err_offset)),
      Instruction::I32Const(36),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(base),
      Instruction::I32Load8U(mem_u8(err_offset + 4)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(base),
      Instruction::I32Load(mem_i32(err_offset + 8)),
      Instruction::LocalGet(base),
      Instruction::I32Load(mem_i32(err_offset + 12)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
    ]);
  }

  /// Allocate Perceus `Result<Unit, String>` from `valid` (`1` = ok, `0` = err) and leave pointer on stack.
  fn emit_build_result_unit_string(&self, b: &mut RawFnBuilder, env: &CompileEnv<'_>, valid: u32, err_msg: &[u8]) {
    let (err_ro_addr, err_ro_len) = env.registry.lookup_string(err_msg);
    let res_layout = self.res_unit_string_layout.as_ref().expect("Result<Unit, String>");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let res_hdr = res_layout.kind_and_size;
    let err_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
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
  }

  /// `$wasi_fs_stat_at(dir_fd: i32, rel_ptr: i32, rel_len: i32) -> i32`
  /// Returns `0` = missing/error, `1` = exists (non-directory), `2` = exists (directory).
  pub(in super::super) fn build_wasi_03_fs_stat_at_fn(&self) -> Function {
    let ft = "wasi:filesystem/types@0.3.1";
    let stat_at_idx = self.imp(ft, "[async-lower][method]descriptor.stat-at");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    // params: 0 = dir_fd, 1 = rel_ptr, 2 = rel_len
    let mut b = RawFnBuilder::new(3);
    let retptr = b.i32();
    let event = b.i32();
    let dot = b.i32();
    let eff_ptr = b.i32();
    let eff_len = b.i32();
    let status = b.i32();
    let completed = b.i32();
    let kind = b.i32();
    let dtype = b.i32();

    for (sz, align, loc) in [(128, 8, retptr), (8, 8, event), (4, 1, dot)] {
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
      Instruction::LocalGet(2),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(dot),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Store8(mem_u8(0)),
      Instruction::LocalGet(dot),
      Instruction::LocalSet(eff_ptr),
      Instruction::I32Const(1),
      Instruction::LocalSet(eff_len),
      Instruction::Else,
      Instruction::LocalGet(1),
      Instruction::LocalSet(eff_ptr),
      Instruction::LocalGet(2),
      Instruction::LocalSet(eff_len),
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Const(1), // path-flags::symlink-follow
      Instruction::LocalGet(eff_ptr),
      Instruction::LocalGet(eff_len),
      Instruction::LocalGet(retptr),
      Instruction::Call(stat_at_idx),
      Instruction::LocalSet(status),
    ]);
    self.emit_async_subtask_wait(&mut b, status, event, completed);
    b.extend([
      Instruction::I32Const(0),
      Instruction::LocalSet(kind),
      Instruction::LocalGet(completed),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      // Ok(descriptor-stat): descriptor-type discriminant is at offset 8
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(8)),
      Instruction::LocalTee(dtype),
      Instruction::I32Const(2), // descriptor-type::directory
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(2),
      Instruction::LocalSet(kind),
      Instruction::Else,
      Instruction::I32Const(1),
      Instruction::LocalSet(kind),
      Instruction::End,
      // Free descriptor-type::other(option<string>) if present
      Instruction::LocalGet(dtype),
      Instruction::I32Const(7),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load8U(mem_u8(12)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(16)),
      Instruction::LocalGet(retptr),
      Instruction::I32Load(mem_i32(20)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
      Instruction::Else,
    ]);
    // Err(error-code) starts at offset 8 (align 8 of result<descriptor-stat, error-code>)
    self.emit_free_error_code_other(&mut b, retptr, 8);
    b.extend([
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(retptr),
      Instruction::I32Const(128),
      Instruction::Call(free_idx),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(dot),
      Instruction::I32Const(4),
      Instruction::Call(free_idx),
      Instruction::LocalGet(kind),
    ]);
    b.finish()
  }

  /// `FsPath .exists?` (consumes `fspath_ptr`, returns `i32` Bool `0|1`).
  pub(in super::super) fn build_wasi_03_fs_exists_fn(&self, env: &CompileEnv<'_>) -> Function {
    let select_idx = self.fn_fs_select_preopen.expect("select_preopen");
    let stat_at_idx = self.fn_fs_stat_at.expect("fs_stat_at");
    let drop_desc = self.imp("wasi:filesystem/types@0.3.1", "[resource-drop]descriptor");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    // param 0: fspath_ptr (consumed)
    let mut b = RawFnBuilder::new(1);
    let path_str = b.i32();
    let out = b.i32();
    let exists = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(out),
      Instruction::I32Const(0),
      Instruction::LocalSet(exists),
      Instruction::LocalGet(path_str),
      Instruction::LocalGet(out),
      Instruction::Call(select_idx),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(8)),
      Instruction::Call(stat_at_idx),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalSet(exists),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::End,
      Instruction::LocalGet(out),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(exists),
    ]);
    b.finish()
  }

  /// `FsPath .create-dir-all!` (consumes `fspath_ptr`, returns `Result<Unit, String>`).
  pub(in super::super) fn build_wasi_03_fs_create_dir_all_fn(&self, env: &CompileEnv<'_>) -> Function {
    let ft = "wasi:filesystem/types@0.3.1";
    let select_idx = self.fn_fs_select_preopen.expect("select_preopen");
    let stat_at_idx = self.fn_fs_stat_at.expect("fs_stat_at");
    let create_dir_idx = self.imp(ft, "[async-lower][method]descriptor.create-directory-at");
    let drop_desc = self.imp(ft, "[resource-drop]descriptor");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    // param 0: fspath_ptr (consumed)
    let mut b = RawFnBuilder::new(1);
    let path_str = b.i32();
    let out = b.i32();
    let fd = b.i32();
    let rel_ptr = b.i32();
    let rel_len = b.i32();
    let result = b.i32();
    let event = b.i32();
    let i = b.i32();
    let status = b.i32();
    let completed = b.i32();
    let err_code = b.i32();
    let valid = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(out),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::LocalGet(path_str),
      Instruction::LocalGet(out),
      Instruction::Call(select_idx),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(fd),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(rel_ptr),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(rel_len),
      Instruction::LocalGet(rel_len),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      // Exact match on an existing preopen root directory succeeds.
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(32),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(result),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::I32Const(1),
      Instruction::LocalSet(i),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(i),
      Instruction::LocalGet(rel_len),
      Instruction::I32GtU,
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::BrIf(1),
      // Trigger on segment boundary: i == rel_len || rel_ptr[i] == '/'
      Instruction::LocalGet(i),
      Instruction::LocalGet(rel_len),
      Instruction::I32Eq,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(1),
      Instruction::Else,
      Instruction::LocalGet(rel_ptr),
      Instruction::LocalGet(i),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::End,
      // Skip empty segment if previous char was '/'
      Instruction::LocalGet(rel_ptr),
      Instruction::LocalGet(i),
      Instruction::I32Add,
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Ne,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(rel_ptr),
      Instruction::LocalGet(i),
      Instruction::LocalGet(result),
      Instruction::Call(create_dir_idx),
      Instruction::LocalSet(status),
    ]);
    self.emit_async_subtask_wait(&mut b, status, event, completed);
    b.extend([
      Instruction::LocalGet(completed),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::If(BlockType::Empty),
      // Err(error-code) at offset 4
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::LocalSet(err_code),
    ]);
    self.emit_free_error_code_other(&mut b, result, 4);
    b.extend([
      Instruction::LocalGet(err_code),
      Instruction::I32Const(6), // error-code::exist
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      // Existing path is OK only if it is a directory (`stat_at == 2`).
      Instruction::LocalGet(fd),
      Instruction::LocalGet(rel_ptr),
      Instruction::LocalGet(i),
      Instruction::Call(stat_at_idx),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::Else,
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(i),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(i),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(result),
      Instruction::I32Const(32),
      Instruction::Call(free_idx),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(fd),
      Instruction::Call(drop_desc),
      Instruction::End,
      Instruction::LocalGet(out),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
    ]);
    self.emit_build_result_unit_string(&mut b, env, valid, FS_CREATE_DIR_ALL_ERR_MSG);
    b.finish()
  }

  /// `FsPath .remove-file!` (consumes `fspath_ptr`, returns `Result<Unit, String>`).
  pub(in super::super) fn build_wasi_03_fs_remove_file_fn(&self, env: &CompileEnv<'_>) -> Function {
    let ft = "wasi:filesystem/types@0.3.1";
    let select_idx = self.fn_fs_select_preopen.expect("select_preopen");
    let unlink_idx = self.imp(ft, "[async-lower][method]descriptor.unlink-file-at");
    let drop_desc = self.imp(ft, "[resource-drop]descriptor");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    // param 0: fspath_ptr (consumed)
    let mut b = RawFnBuilder::new(1);
    let path_str = b.i32();
    let out = b.i32();
    let fd = b.i32();
    let result = b.i32();
    let event = b.i32();
    let status = b.i32();
    let completed = b.i32();
    let valid = b.i32();

    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_str),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(out),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::LocalGet(path_str),
      Instruction::LocalGet(out),
      Instruction::Call(select_idx),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(fd),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(8)),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(32),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(result),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
      Instruction::LocalGet(fd),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalGet(out),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalGet(result),
      Instruction::Call(unlink_idx),
      Instruction::LocalSet(status),
    ]);
    self.emit_async_subtask_wait(&mut b, status, event, completed);
    b.extend([
      Instruction::LocalGet(completed),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Else,
    ]);
    self.emit_free_error_code_other(&mut b, result, 4);
    b.extend([
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(result),
      Instruction::I32Const(32),
      Instruction::Call(free_idx),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::LocalGet(fd),
      Instruction::Call(drop_desc),
      Instruction::End,
      Instruction::LocalGet(out),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
    ]);
    self.emit_build_result_unit_string(&mut b, env, valid, FS_REMOVE_FILE_ERR_MSG);
    b.finish()
  }

  /// `FsPath .rename!` (consumes `from_fspath_ptr` & `to_fspath_ptr`, returns `Result<Unit, String>`).
  pub(in super::super) fn build_wasi_03_fs_rename_fn(&self, env: &CompileEnv<'_>) -> Function {
    let ft = "wasi:filesystem/types@0.3.1";
    let select_idx = self.fn_fs_select_preopen.expect("select_preopen");
    let rename_idx = self.imp(ft, "[async-lower][method]descriptor.rename-at");
    let drop_desc = self.imp(ft, "[resource-drop]descriptor");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    // params: 0 = from_fspath_ptr (consumed), 1 = to_fspath_ptr (consumed)
    let mut b = RawFnBuilder::new(2);
    let old_out = b.i32();
    let new_out = b.i32();
    let old_ok = b.i32();
    let new_ok = b.i32();
    let params = b.i32();
    let result = b.i32();
    let event = b.i32();
    let status = b.i32();
    let completed = b.i32();
    let valid = b.i32();

    for loc in [old_out, new_out] {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(12),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(loc),
      ]);
    }
    b.extend([
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalGet(old_out),
      Instruction::Call(select_idx),
      Instruction::LocalSet(old_ok),
      Instruction::LocalGet(1),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalGet(new_out),
      Instruction::Call(select_idx),
      Instruction::LocalSet(new_ok),
      Instruction::LocalGet(old_ok),
      Instruction::LocalGet(new_ok),
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(old_out),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::LocalGet(new_out),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(24),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(params),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(32),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(result),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
      // params: [old_fd, old_ptr, old_len, new_fd, new_ptr, new_len]
      Instruction::LocalGet(params),
      Instruction::LocalGet(old_out),
      Instruction::I32Load(mem_i32(0)),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(old_out),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(old_out),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(new_out),
      Instruction::I32Load(mem_i32(0)),
      Instruction::I32Store(mem_i32(12)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(new_out),
      Instruction::I32Load(mem_i32(4)),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(new_out),
      Instruction::I32Load(mem_i32(8)),
      Instruction::I32Store(mem_i32(20)),
      Instruction::LocalGet(params),
      Instruction::LocalGet(result),
      Instruction::Call(rename_idx),
      Instruction::LocalSet(status),
    ]);
    self.emit_async_subtask_wait(&mut b, status, event, completed);
    b.extend([
      Instruction::LocalGet(completed),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Else,
    ]);
    self.emit_free_error_code_other(&mut b, result, 4);
    b.extend([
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
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(old_ok),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(old_out),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::End,
      Instruction::LocalGet(new_ok),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(new_out),
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(drop_desc),
      Instruction::End,
      Instruction::LocalGet(old_out),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(new_out),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(1),
      Instruction::Call(env.import_offset + FN_RC_DROP),
    ]);
    self.emit_build_result_unit_string(&mut b, env, valid, FS_RENAME_ERR_MSG);
    b.finish()
  }
}
