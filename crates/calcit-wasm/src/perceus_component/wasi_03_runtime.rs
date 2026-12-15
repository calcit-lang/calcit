//! WASI 0.3.1 `wasi:cli/command@0.3.1` & `wasi:filesystem@0.3.1` runtime helpers.

use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_BUFFER, DESC_LIST_HEAP, DESC_STRING, FN_ALLOC, FN_LIST_PREPARE_APPEND, FN_RC_DROP, FN_RC_DUP, FN_STR_FROM_RODATA,
  FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG, MIN_ALLOC_BYTES, mem_i32, mem_u8,
};

use super::{
  ComponentModulePlan, FS_READ_BYTES_ERR_MSG, FS_READ_ERR_MSG, FS_WRITE_ERR_MSG, READ_STDIN_ERR_MSG, RawFnBuilder,
  WASI_GUEST_PATH_LIMIT, WASI_PREOPEN_FD_LIMIT, WASI_PREOPEN_NAME_LIMIT, WASI_TEXT_FILE_LIMIT,
};

// ---------------------------------------------------------------------------
// WASI 0.3.1 `wasi:cli/command@0.3.1` & `wasi:filesystem@0.3.1` Runtime Helpers
// ---------------------------------------------------------------------------

impl ComponentModulePlan {
  /// Write `(ptr, len)` to WASI 0.3.1 `wasi:cli/{stdout,stderr}@0.3.1`.
  pub(super) fn build_wasi_03_stdio_write_fn(&self, iface: &str) -> Function {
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

  /// Write `(ptr, len)` to WASI 0.2.12 `wasi:cli/{stdout,stderr}@0.2.12` (used in `--world http`).
  pub(super) fn build_http_02_stdio_write_fn(&self, iface: &str) -> Function {
    let get_stream = self.imp(&format!("wasi:cli/{iface}@0.2.12"), &format!("get-{iface}"));
    let drop_stream = self.imp("wasi:io/streams@0.2.12", "[resource-drop]output-stream");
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
  pub(super) fn build_wasi_03_get_args_fn(&self, import_offset: u32) -> Function {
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
  pub(super) fn build_wasi_get_env_fn(&self, import_offset: u32, env_module: &str) -> Function {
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

  /// `&secure-random-bytes(size: f64, err_str: i32) -> Result<Buffer, String>` (consumes `err_str`).
  pub(super) fn build_wasi_random_bytes_fn(&self, import_offset: u32, rand_module: &str) -> Function {
    let get_rand_idx = self.imp(rand_module, "get-random-bytes");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let res_layout = self.res_buffer_string_layout.as_ref().expect("Result<Buffer, String> layout");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    // Params: 0=size(f64), 1=err_str(i32)
    // Locals: 2=size_i32, 3=aligned, 4=buf_ptr, 5=retptr, 6=offset, 7=rem, 8=chunk_ptr, 9=chunk_len, 10=res_ptr
    let mut f = Function::new([(9, ValType::I32)]);

    // Validate integer `size` in `0..=65536`.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Trunc);
    f.instruction(&Instruction::F64Ne);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Lt);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Const(Ieee64::from(65_536.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(res_layout.total_bytes));
      f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(10));
      f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::I32Const(err_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32TruncF64U);
    f.instruction(&Instruction::LocalTee(2));
    f.instruction(&Instruction::I32Const(19));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(crate::perceus_codegen::LARGE_BLOCK_SIZE_TAG));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(crate::perceus_codegen::FREE_LIST_MAX_BYTES));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(DESC_BUFFER));
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Const(8));
      f.instruction(&Instruction::Call(realloc_idx));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(6));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalTee(7));
        f.instruction(&Instruction::I64ExtendI32U);
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(get_rand_idx));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load(mem_i32(4)));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::Call(free_idx));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(8));
          f.instruction(&Instruction::Call(free_idx));

          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));

          f.instruction(&Instruction::I32Const(res_layout.total_bytes));
          f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(10));
          f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(err_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(free_idx));

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(8));
      f.instruction(&Instruction::Call(free_idx));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));

    f.instruction(&Instruction::I32Const(res_layout.total_bytes));
    f.instruction(&Instruction::Call(import_offset + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(10));
    f.instruction(&Instruction::I32Const(res_layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::End);
    f
  }

  /// Read bounded stream (stdin or file) into CABI `(ptr, len)` pair at `out_pair`.
  #[allow(clippy::too_many_arguments)]
  fn emit_wasi_03_stream_read_body(
    &self,
    b: &mut RawFnBuilder,
    is_file: bool,
    open_fn: Option<u32>,
    drop_desc_fn: Option<u32>,
    read_via_stream_idx: u32,
    stream_read_idx: u32,
    stream_drop_idx: u32,
    future_read_idx: u32,
    future_drop_idx: u32,
  ) {
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");

    let out_param = u32::from(is_file);
    let opened = b.i32();
    let pair = b.i32();
    let data = b.i32();
    let data_cap = b.i32();
    let new_cap = b.i32();
    let future_result = b.i32();
    let event = b.i32();
    let fd = b.i32();
    let stream = b.i32();
    let future = b.i32();
    let ws = b.i32();
    let count = b.i32();
    let requested = b.i32();
    let status = b.i32();
    let kind = b.i32();
    let progress = b.i32();
    let done = b.i32();
    let valid = b.i32();
    let stream_owned = b.i32();
    let future_status = b.i32();

    b.extend([
      Instruction::LocalGet(out_param),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(out_param),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
    ]);

    if let Some(open_idx) = open_fn {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(4),
        Instruction::I32Const(12),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(opened),
        Instruction::LocalGet(0),
        Instruction::I32Const(0),
        Instruction::I32Const(1),
        Instruction::LocalGet(opened),
        Instruction::Call(open_idx),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(opened),
        Instruction::I32Const(12),
        Instruction::Call(free_idx),
        Instruction::I32Const(0),
        Instruction::Return,
        Instruction::End,
        Instruction::LocalGet(opened),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalSet(fd),
      ]);
    }

    // Start with a modest 4 KiB buffer and grow via `cabi_realloc` up to `WASI_TEXT_FILE_LIMIT + 1`.
    b.extend([
      Instruction::I32Const(4096),
      Instruction::LocalSet(data_cap),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::LocalGet(data_cap),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(data),
    ]);
    for (sz, align, loc) in [(8, 4, pair), (32, 4, future_result), (8, 8, event)] {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(align),
        Instruction::I32Const(sz),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(loc),
      ]);
    }

    if is_file {
      b.extend([Instruction::LocalGet(fd), Instruction::I64Const(0)]);
    }
    b.extend([
      Instruction::LocalGet(pair),
      Instruction::Call(read_via_stream_idx),
      Instruction::LocalGet(pair),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(stream),
      Instruction::LocalGet(pair),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(future),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::I32Const(0),
      Instruction::LocalSet(count),
      Instruction::I32Const(0),
      Instruction::LocalSet(done),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(done),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::BrIf(1),
      // Grow `data` when full and under `WASI_TEXT_FILE_LIMIT + 1`.
      Instruction::LocalGet(count),
      Instruction::LocalGet(data_cap),
      Instruction::I32Eq,
      Instruction::LocalGet(data_cap),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
      Instruction::I32LtU,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(data_cap),
      Instruction::I32Const(1),
      Instruction::I32Shl,
      Instruction::LocalTee(new_cap),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
      Instruction::LocalSet(new_cap),
      Instruction::End,
      Instruction::LocalGet(data),
      Instruction::LocalGet(data_cap),
      Instruction::I32Const(1),
      Instruction::LocalGet(new_cap),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(data),
      Instruction::LocalGet(new_cap),
      Instruction::LocalSet(data_cap),
      Instruction::End,
      Instruction::LocalGet(data_cap),
      Instruction::LocalGet(count),
      Instruction::I32Sub,
      Instruction::I32Const(64 * 1024),
      Instruction::I32LtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::LocalGet(data_cap),
      Instruction::LocalGet(count),
      Instruction::I32Sub,
      Instruction::Else,
      Instruction::I32Const(64 * 1024),
      Instruction::End,
      Instruction::LocalSet(requested),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(data),
      Instruction::LocalGet(count),
      Instruction::I32Add,
      Instruction::LocalGet(requested),
      Instruction::Call(stream_read_idx),
      Instruction::LocalSet(status),
      Instruction::LocalGet(status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(stream),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(status),
      Instruction::LocalGet(stream),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::LocalSet(kind),
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(progress),
      Instruction::LocalGet(requested),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(count),
      Instruction::LocalGet(progress),
      Instruction::I32Add,
      Instruction::LocalTee(count),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(done),
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(kind),
      Instruction::I32Eqz,
      Instruction::LocalGet(progress),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::I32Or,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Ne,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop_idx),
      Instruction::End,
      Instruction::LocalGet(valid),
      Instruction::LocalSet(stream_owned),
      Instruction::LocalGet(future),
      Instruction::LocalGet(future_result),
      Instruction::Call(future_read_idx),
      Instruction::LocalTee(future_status),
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
      Instruction::LocalSet(future_status),
      Instruction::LocalGet(future),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(future_status),
      Instruction::I32Eqz,
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::LocalGet(valid),
      Instruction::I32And,
      Instruction::LocalGet(done),
      Instruction::I32And,
      Instruction::LocalSet(valid),
    ]);

    if is_file {
      // Reclaim optional `error-code::other(option<string>)` if future errored.
      b.extend([
        Instruction::LocalGet(future_status),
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
      ]);
    }

    b.extend([
      Instruction::LocalGet(stream_owned),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop_idx),
      Instruction::End,
      Instruction::LocalGet(future),
      Instruction::Call(future_drop_idx),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
    ]);

    if let Some(drop_desc) = drop_desc_fn {
      b.extend([
        Instruction::LocalGet(fd),
        Instruction::Call(drop_desc),
        Instruction::LocalGet(opened),
        Instruction::I32Const(12),
        Instruction::Call(free_idx),
      ]);
    }

    for (loc, sz) in [(pair, 8), (future_result, 32), (event, 8)] {
      b.extend([Instruction::LocalGet(loc), Instruction::I32Const(sz), Instruction::Call(free_idx)]);
    }

    // Store `(data, count, data_cap)` -> caller frees `(data, data_cap)`.
    b.extend([
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(out_param),
      Instruction::LocalGet(data),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(out_param),
      Instruction::LocalGet(count),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(out_param),
      Instruction::LocalGet(data_cap),
      Instruction::I32Store(mem_i32(8)),
      Instruction::I32Const(1),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(data),
      Instruction::LocalGet(data_cap),
      Instruction::Call(free_idx),
      Instruction::I32Const(0),
    ]);
  }

  /// `read-stdin-text() -> Result<String, String>` on WASI 0.3.1.
  pub(super) fn build_wasi_03_read_stdin_fn(&self, env: &CompileEnv<'_>) -> Function {
    let m = "wasi:cli/stdin@0.3.1";
    let read_via = self.imp(m, "read-via-stream");
    let s_read = self.imp(m, "[async-lower][stream-read-0]read-via-stream");
    let s_drop = self.imp(m, "[stream-drop-readable-0]read-via-stream");
    let f_read = self.imp(m, "[future-read-1]read-via-stream");
    let f_drop = self.imp(m, "[future-drop-readable-1]read-via-stream");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");
    let (err_ro_addr, err_ro_len) = env.registry.lookup_string(READ_STDIN_ERR_MSG);
    let res_layout = self.res_string_string_layout.as_ref().expect("Result<String, String>");
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let ok_off = 16u64;
    let err_off = 16u64;
    let res_hdr = res_layout.kind_and_size;

    // Implement an inline stream read into a 12-byte scratch `(ptr, len, cap)` then wrap Result.
    let mut b = RawFnBuilder::new(0);
    // Delegate via local scratch block using a sub-helper pattern:
    // Actually we can allocate 12-byte `out_triple` and run the stdin stream read inline!
    let out_triple = b.i32();
    let ok_flag = b.i32();
    let d_ptr = b.i32();
    let d_len = b.i32();
    let d_cap = b.i32();
    let payload_str = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(12),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(out_triple),
    ]);

    // Inline stdin stream read storing `(ptr, len, cap)` at `out_triple` and setting `ok_flag`.
    {
      let pair = b.i32();
      let data = b.i32();
      let data_cap = b.i32();
      let new_cap = b.i32();
      let future_result = b.i32();
      let event = b.i32();
      let stream = b.i32();
      let future = b.i32();
      let ws = b.i32();
      let count = b.i32();
      let requested = b.i32();
      let status = b.i32();
      let kind = b.i32();
      let progress = b.i32();
      let done = b.i32();
      let valid = b.i32();
      let stream_owned = b.i32();
      let future_status = b.i32();
      let ws_new = self.imp("$root", "[waitable-set-new]");
      let ws_wait = self.imp("$root", "[waitable-set-wait]");
      let ws_drop = self.imp("$root", "[waitable-set-drop]");
      let w_join = self.imp("$root", "[waitable-join]");

      b.extend([
        Instruction::I32Const(4096),
        Instruction::LocalSet(data_cap),
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(1),
        Instruction::LocalGet(data_cap),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(data),
      ]);
      for (sz, align, loc) in [(8, 4, pair), (32, 4, future_result), (8, 8, event)] {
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
        Instruction::LocalGet(pair),
        Instruction::Call(read_via),
        Instruction::LocalGet(pair),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalSet(stream),
        Instruction::LocalGet(pair),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(future),
        Instruction::Call(ws_new),
        Instruction::LocalSet(ws),
        Instruction::I32Const(0),
        Instruction::LocalSet(count),
        Instruction::I32Const(0),
        Instruction::LocalSet(done),
        Instruction::I32Const(1),
        Instruction::LocalSet(valid),
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(done),
        Instruction::LocalGet(valid),
        Instruction::I32Eqz,
        Instruction::I32Or,
        Instruction::BrIf(1),
        Instruction::LocalGet(count),
        Instruction::LocalGet(data_cap),
        Instruction::I32Eq,
        Instruction::LocalGet(data_cap),
        Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
        Instruction::I32LtU,
        Instruction::I32And,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(data_cap),
        Instruction::I32Const(1),
        Instruction::I32Shl,
        Instruction::LocalTee(new_cap),
        Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(WASI_TEXT_FILE_LIMIT + 1),
        Instruction::LocalSet(new_cap),
        Instruction::End,
        Instruction::LocalGet(data),
        Instruction::LocalGet(data_cap),
        Instruction::I32Const(1),
        Instruction::LocalGet(new_cap),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(data),
        Instruction::LocalGet(new_cap),
        Instruction::LocalSet(data_cap),
        Instruction::End,
        Instruction::LocalGet(data_cap),
        Instruction::LocalGet(count),
        Instruction::I32Sub,
        Instruction::I32Const(64 * 1024),
        Instruction::I32LtU,
        Instruction::If(BlockType::Result(ValType::I32)),
        Instruction::LocalGet(data_cap),
        Instruction::LocalGet(count),
        Instruction::I32Sub,
        Instruction::Else,
        Instruction::I32Const(64 * 1024),
        Instruction::End,
        Instruction::LocalSet(requested),
        Instruction::LocalGet(stream),
        Instruction::LocalGet(data),
        Instruction::LocalGet(count),
        Instruction::I32Add,
        Instruction::LocalGet(requested),
        Instruction::Call(s_read),
        Instruction::LocalSet(status),
        Instruction::LocalGet(status),
        Instruction::I32Const(-1),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(stream),
        Instruction::LocalGet(ws),
        Instruction::Call(w_join),
        Instruction::LocalGet(ws),
        Instruction::LocalGet(event),
        Instruction::Call(ws_wait),
        Instruction::I32Const(2),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalGet(stream),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(event),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(status),
        Instruction::LocalGet(stream),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::End,
        Instruction::LocalGet(status),
        Instruction::I32Const(15),
        Instruction::I32And,
        Instruction::LocalSet(kind),
        Instruction::LocalGet(status),
        Instruction::I32Const(4),
        Instruction::I32ShrU,
        Instruction::LocalTee(progress),
        Instruction::LocalGet(requested),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::Unreachable,
        Instruction::End,
        Instruction::LocalGet(count),
        Instruction::LocalGet(progress),
        Instruction::I32Add,
        Instruction::LocalTee(count),
        Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
        Instruction::I32GtU,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(0),
        Instruction::LocalSet(valid),
        Instruction::End,
        Instruction::LocalGet(kind),
        Instruction::I32Const(1),
        Instruction::I32Eq,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(1),
        Instruction::LocalSet(done),
        Instruction::End,
        Instruction::LocalGet(kind),
        Instruction::I32Const(0),
        Instruction::I32Ne,
        Instruction::LocalGet(kind),
        Instruction::I32Eqz,
        Instruction::LocalGet(progress),
        Instruction::I32Eqz,
        Instruction::I32And,
        Instruction::I32Or,
        Instruction::LocalGet(kind),
        Instruction::I32Const(1),
        Instruction::I32Ne,
        Instruction::I32And,
        Instruction::If(BlockType::Empty),
        Instruction::I32Const(0),
        Instruction::LocalSet(valid),
        Instruction::End,
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
        Instruction::LocalGet(valid),
        Instruction::I32Eqz,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(stream),
        Instruction::Call(s_drop),
        Instruction::End,
        Instruction::LocalGet(valid),
        Instruction::LocalSet(stream_owned),
        Instruction::LocalGet(future),
        Instruction::LocalGet(future_result),
        Instruction::Call(f_read),
        Instruction::LocalTee(future_status),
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
        Instruction::LocalSet(future_status),
        Instruction::LocalGet(future),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::End,
        Instruction::LocalGet(future_status),
        Instruction::I32Eqz,
        Instruction::LocalGet(future_result),
        Instruction::I32Load8U(mem_u8(0)),
        Instruction::I32Eqz,
        Instruction::I32And,
        Instruction::LocalGet(valid),
        Instruction::I32And,
        Instruction::LocalGet(done),
        Instruction::I32And,
        Instruction::LocalSet(ok_flag),
        Instruction::LocalGet(stream_owned),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(stream),
        Instruction::Call(s_drop),
        Instruction::End,
        Instruction::LocalGet(future),
        Instruction::Call(f_drop),
        Instruction::LocalGet(ws),
        Instruction::Call(ws_drop),
      ]);
      for (loc, sz) in [(pair, 8), (future_result, 32), (event, 8)] {
        b.extend([Instruction::LocalGet(loc), Instruction::I32Const(sz), Instruction::Call(free_idx)]);
      }
      b.extend([
        Instruction::LocalGet(data),
        Instruction::LocalSet(d_ptr),
        Instruction::LocalGet(count),
        Instruction::LocalSet(d_len),
        Instruction::LocalGet(data_cap),
        Instruction::LocalSet(d_cap),
      ]);
    }

    b.extend([
      Instruction::LocalGet(out_triple),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_len),
      Instruction::Call(utf8_idx),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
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
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(payload_str),
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_cap),
      Instruction::Call(free_idx),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload_str),
      Instruction::I32Store(mem_i32(ok_off)),
      Instruction::Else,
      Instruction::LocalGet(d_ptr),
      Instruction::LocalGet(d_cap),
      Instruction::Call(free_idx),
      Instruction::I32Const(err_ro_addr),
      Instruction::I32Const(err_ro_len),
      Instruction::Call(env.import_offset + FN_STR_FROM_RODATA),
      Instruction::LocalSet(payload_str),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(payload_str),
      Instruction::I32Store(mem_i32(err_off)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// Select longest matching WASI 0.3.1 preopen directory for Perceus `path_str`.
  pub(super) fn build_wasi_03_select_preopen_fn(&self) -> Function {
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
  pub(super) fn build_wasi_03_open_at_fn(&self) -> Function {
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
  pub(super) fn build_wasi_03_fs_read_raw_fn(&self) -> Function {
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
  pub(super) fn build_wasi_03_fs_read_result_fn(&self, env: &CompileEnv<'_>, as_text: bool) -> Function {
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
  pub(super) fn build_wasi_03_fs_write_fn(&self, env: &CompileEnv<'_>) -> Function {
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

  /// Suspend WASI 0.3.1 command task for `ms` milliseconds (`(ms: f64, err_str: i32) -> Result<Unit, String>`).
  /// Consumes `err_str` (`rc` transferred on `:err`, or `FN_RC_DROP`ped on `:ok`).
  pub(super) fn build_wasi_03_wait_fn(&self, import_offset: u32) -> Function {
    let wait_for_idx = self.imp("wasi:clocks/monotonic-clock@0.3.1", "[async-lower]wait-for");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let sub_drop = self.imp("$root", "[subtask-drop]");
    let res_layout = self.res_unit_string_layout.as_ref().expect("Result<Unit, String>");
    let res_hdr = res_layout.kind_and_size;
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    // params: 0 = ms (f64), 1 = err_str (i32)
    let mut b = RawFnBuilder::new(2);
    let status = b.i32();
    let subtask = b.i32();
    let ws = b.i32();
    let event = b.i32();
    let ok_flag = b.i32();
    let res_ptr = b.i32();

    b.extend([
      Instruction::I32Const(0),
      Instruction::LocalSet(ok_flag),
      Instruction::LocalGet(0),
      Instruction::LocalGet(0),
      Instruction::F64Trunc,
      Instruction::F64Ne,
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(0.0)),
      Instruction::F64Lt,
      Instruction::I32Or,
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(4_294_967_295.0)),
      Instruction::F64Gt,
      Instruction::I32Or,
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(0.0)),
      Instruction::F64Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(ok_flag),
      Instruction::Else,
      Instruction::LocalGet(0),
      Instruction::I64TruncF64U,
      Instruction::I64Const(1_000_000),
      Instruction::I64Mul,
      Instruction::Call(wait_for_idx),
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
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::LocalGet(subtask),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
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
      Instruction::LocalSet(ok_flag),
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
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::Else,
      Instruction::LocalGet(status),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::LocalSet(ok_flag),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(res_layout.total_bytes),
      Instruction::Call(import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(ok_flag),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::Call(import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(ok_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::LocalGet(res_ptr),
      Instruction::I32Const(err_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  /// Bounded WASI 0.3.1 directory listing & recursive walk (`(path_str, err_str, recursive, wrap_fs_path) -> Result`).
  /// Consumes both `path_str` and `err_str`, enforces max depth 64 without following symlinks,
  /// skips `.` and `..`, sorts entries lexicographically by UTF-8 bytes, and frees all CABI allocations.
  pub(super) fn build_wasi_03_fs_read_dir_fn(&self, env: &CompileEnv<'_>) -> Function {
    const WASI_DIR_ENTRY_LIMIT: i32 = 4096;
    const WASI_DIR_NAME_LIMIT: i32 = 4096;
    const WASI_DIR_PATH_BYTES_LIMIT: i32 = 4 * 1024 * 1024;
    const WASI_DIR_MAX_WALK_DEPTH: i32 = 64;
    const BATCH_ENTRIES: i32 = 16;
    const BATCH_BYTES: i32 = BATCH_ENTRIES * 24;

    let ft = "wasi:filesystem/types@0.3.1";
    let open_idx = self.fn_fs_open_at.expect("fs_open_at");
    let read_dir_idx = self.imp(ft, "[method]descriptor.read-directory");
    let stream_read_idx = self.imp(ft, "[async-lower][stream-read-0][method]descriptor.read-directory");
    let stream_drop_idx = self.imp(ft, "[stream-drop-readable-0][method]descriptor.read-directory");
    let future_read_idx = self.imp(ft, "[future-read-1][method]descriptor.read-directory");
    let future_drop_idx = self.imp(ft, "[future-drop-readable-1][method]descriptor.read-directory");
    let drop_desc_idx = self.imp(ft, "[resource-drop]descriptor");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");

    let fsp_layout = self.fs_path_layout.as_ref().expect("FsPath layout");
    let res_fsp_layout = self
      .res_list_fs_path_string_layout
      .as_ref()
      .expect("Result<List<FsPath>, String> layout");
    let res_str_layout = self
      .res_list_string_string_layout
      .as_ref()
      .expect("Result<List<String>, String> layout");
    let fsp_ok_idx = res_fsp_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let fsp_err_idx = res_fsp_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let str_ok_idx = res_str_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let str_err_idx = res_str_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;

    // params: 0 = path_str, 1 = err_str, 2 = recursive (0/1), 3 = wrap_fs_path (0/1)
    let mut b = RawFnBuilder::new(4);
    let path_len = b.i32();
    let list_ptr = b.i32();
    let queue_bytes = b.i32();
    let queue = b.i32();
    let q_head = b.i32();
    let q_tail = b.i32();
    let cur_path = b.i32();
    let cur_depth = b.i32();
    let separator_len = b.i32();
    let opened = b.i32();
    let pair = b.i32();
    let entries = b.i32();
    let future_result = b.i32();
    let event = b.i32();
    let fd = b.i32();
    let stream = b.i32();
    let future = b.i32();
    let ws = b.i32();
    let count = b.i32();
    let total_path_bytes = b.i32();
    let done = b.i32();
    let valid = b.i32();
    let status = b.i32();
    let kind = b.i32();
    let progress = b.i32();
    let entry_idx = b.i32();
    let entry = b.i32();
    let entry_type = b.i32();
    let name = b.i32();
    let name_len = b.i32();
    let entry_valid = b.i32();
    let name_index = b.i32();
    let name_byte = b.i32();
    let skip = b.i32();
    let new_len = b.i32();
    let aligned = b.i32();
    let size_tag = b.i32();
    let child_str = b.i32();
    let len_a = b.i32();
    let len_b = b.i32();
    let min_len = b.i32();
    let cmp_ge = b.i32();
    let ci = b.i32();
    let ba = b.i32();
    let bb = b.i32();
    let stream_owned = b.i32();
    let future_status = b.i32();
    let wi = b.i32();
    let fsp_ptr = b.i32();
    let res_ptr = b.i32();
    let res_hdr = b.i32();
    let res_ok = b.i32();
    let res_err = b.i32();

    // Select Result<List<FsPath>, String> vs Result<List<String>, String> metadata.
    b.extend([
      Instruction::I32Const(res_fsp_layout.kind_and_size),
      Instruction::I32Const(res_str_layout.kind_and_size),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_hdr),
      Instruction::I32Const(fsp_ok_idx),
      Instruction::I32Const(str_ok_idx),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_ok),
      Instruction::I32Const(fsp_err_idx),
      Instruction::I32Const(str_err_idx),
      Instruction::LocalGet(3),
      Instruction::Select,
      Instruction::LocalSet(res_err),
    ]);

    // Reject empty or oversized root path immediately.
    b.extend([
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalTee(path_len),
      Instruction::I32Eqz,
      Instruction::LocalGet(path_len),
      Instruction::I32Const(WASI_DIR_PATH_BYTES_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::I32Const(res_fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_err),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(res_ptr),
      Instruction::Return,
      Instruction::End,
    ]);

    // Allocate empty Perceus DESC_LIST_HEAP (16 bytes, count = 0).
    b.extend([
      Instruction::I32Const(16),
      Instruction::Call(env.import_offset + FN_ALLOC),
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
      Instruction::I32Const((WASI_DIR_ENTRY_LIMIT + 1) * 8),
      Instruction::I32Const(8),
      Instruction::LocalGet(2),
      Instruction::Select,
      Instruction::LocalSet(queue_bytes),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::LocalGet(queue_bytes),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(queue),
    ]);
    for (sz, align, loc) in [
      (12, 4, opened),
      (8, 4, pair),
      (BATCH_BYTES, 4, entries),
      (32, 4, future_result),
      (8, 8, event),
    ] {
      b.extend([
        Instruction::I32Const(0),
        Instruction::I32Const(0),
        Instruction::I32Const(align),
        Instruction::I32Const(sz),
        Instruction::Call(realloc_idx),
        Instruction::LocalSet(loc),
      ]);
    }

    // Seed BFS queue[0] = (path_str, depth=0), transferring caller's ownership of path_str.
    b.extend([
      Instruction::LocalGet(queue),
      Instruction::LocalGet(0),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(queue),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(4)),
      Instruction::I32Const(0),
      Instruction::LocalSet(q_head),
      Instruction::I32Const(1),
      Instruction::LocalSet(q_tail),
      Instruction::I32Const(0),
      Instruction::LocalSet(count),
      Instruction::I32Const(0),
      Instruction::LocalSet(total_path_bytes),
      Instruction::I32Const(1),
      Instruction::LocalSet(valid),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::LocalGet(q_head),
      Instruction::LocalGet(q_tail),
      Instruction::I32GeU,
      Instruction::I32Or,
      Instruction::BrIf(1),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(cur_path),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(cur_depth),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_head),
      Instruction::LocalGet(cur_path),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalSet(path_len),
      Instruction::I32Const(1),
      Instruction::LocalSet(separator_len),
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(11),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(separator_len),
      Instruction::End,
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(2), // open-flags::directory
      Instruction::I32Const(1), // descriptor-flags::read
      Instruction::LocalGet(opened),
      Instruction::Call(open_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(opened),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalTee(fd),
      Instruction::LocalGet(pair),
      Instruction::Call(read_dir_idx),
      Instruction::LocalGet(pair),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalSet(stream),
      Instruction::LocalGet(pair),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(future),
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::I32Const(0),
      Instruction::LocalSet(done),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(done),
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::BrIf(1),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(entries),
      Instruction::I32Const(BATCH_ENTRIES),
      Instruction::Call(stream_read_idx),
      Instruction::LocalTee(status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::LocalGet(ws),
      Instruction::LocalGet(event),
      Instruction::Call(ws_wait),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(0)),
      Instruction::LocalGet(stream),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(event),
      Instruction::I32Load(mem_i32(4)),
      Instruction::LocalSet(status),
      Instruction::LocalGet(stream),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(status),
      Instruction::I32Const(15),
      Instruction::I32And,
      Instruction::LocalSet(kind),
      Instruction::LocalGet(status),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalTee(progress),
      Instruction::I32Const(BATCH_ENTRIES),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_idx),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(entry_idx),
      Instruction::LocalGet(progress),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(entries),
      Instruction::LocalGet(entry_idx),
      Instruction::I32Const(24),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalTee(entry),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalTee(entry_type),
      Instruction::I32Const(7),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entry),
      Instruction::I32Load8U(mem_u8(4)),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(8)),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(12)),
      Instruction::Call(free_idx),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(16)),
      Instruction::LocalSet(name),
      Instruction::LocalGet(entry),
      Instruction::I32Load(mem_i32(20)),
      Instruction::LocalSet(name_len),
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(entry_valid),
      Instruction::LocalGet(name_len),
      Instruction::I32Eqz,
      Instruction::LocalGet(name_len),
      Instruction::I32Const(WASI_DIR_NAME_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_valid),
      Instruction::Else,
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_len),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_valid),
      Instruction::Else,
      Instruction::I32Const(0),
      Instruction::LocalSet(name_index),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(name_index),
      Instruction::LocalGet(name_len),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_index),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::LocalTee(name_byte),
      Instruction::I32Eqz,
      Instruction::LocalGet(name_byte),
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Eq,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(entry_valid),
      Instruction::Br(2),
      Instruction::End,
      Instruction::LocalGet(name_index),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(name_index),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(entry_valid),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::I32Const(0),
      Instruction::LocalSet(skip),
      Instruction::LocalGet(name_len),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::LocalSet(skip),
      Instruction::End,
      Instruction::LocalGet(name_len),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::LocalGet(name),
      Instruction::I32Load8U(mem_u8(1)),
      Instruction::I32Const(b'.' as i32),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::LocalSet(skip),
      Instruction::End,
      Instruction::LocalGet(skip),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::I32Const(WASI_DIR_ENTRY_LIMIT),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(path_len),
      Instruction::LocalGet(separator_len),
      Instruction::I32Add,
      Instruction::LocalGet(name_len),
      Instruction::I32Add,
      Instruction::LocalTee(new_len),
      Instruction::LocalGet(total_path_bytes),
      Instruction::I32Add,
      Instruction::LocalTee(total_path_bytes),
      Instruction::I32Const(WASI_DIR_PATH_BYTES_LIMIT),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      // Allocate Perceus DESC_STRING `child_str` for `cur_path[/]name`.
      Instruction::LocalGet(new_len),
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
      Instruction::LocalTee(child_str),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(child_str),
      Instruction::LocalGet(size_tag),
      Instruction::I32Const(16),
      Instruction::I32Shl,
      Instruction::I32Const(DESC_STRING),
      Instruction::I32Or,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(child_str),
      Instruction::LocalGet(new_len),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(cur_path),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
      Instruction::LocalGet(separator_len),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::I32Const(b'/' as i32),
      Instruction::I32Store8(mem_u8(0)),
      Instruction::End,
      Instruction::LocalGet(child_str),
      Instruction::I32Const(12),
      Instruction::I32Add,
      Instruction::LocalGet(path_len),
      Instruction::I32Add,
      Instruction::LocalGet(separator_len),
      Instruction::I32Add,
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_len),
      Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
      // Append `child_str` to `list_ptr`; sort once in O(n log n) after traversal completes.
      Instruction::LocalGet(list_ptr),
      Instruction::I32Const(DESC_LIST_HEAP),
      Instruction::Call(env.import_offset + FN_LIST_PREPARE_APPEND),
      Instruction::LocalSet(list_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(count),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(child_str),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(count),
      // Enqueue genuine subdirectories (descriptor-type::directory == 2) only; never follow symlinks (4).
      Instruction::LocalGet(2),
      Instruction::LocalGet(entry_type),
      Instruction::I32Const(2),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cur_depth),
      Instruction::I32Const(WASI_DIR_MAX_WALK_DEPTH),
      Instruction::I32GeU,
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(WASI_DIR_ENTRY_LIMIT),
      Instruction::I32GtU,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::Else,
      Instruction::LocalGet(child_str),
      Instruction::Call(env.import_offset + FN_RC_DUP),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalGet(child_str),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::LocalGet(cur_depth),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(q_tail),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_tail),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(name),
      Instruction::LocalGet(name_len),
      Instruction::Call(free_idx),
      Instruction::LocalGet(entry_idx),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(entry_idx),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(1),
      Instruction::LocalSet(done),
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(0),
      Instruction::I32Ne,
      Instruction::LocalGet(kind),
      Instruction::I32Eqz,
      Instruction::LocalGet(progress),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::I32Or,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Ne,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(valid),
      Instruction::End,
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(valid),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop_idx),
      Instruction::End,
      Instruction::LocalGet(valid),
      Instruction::LocalSet(stream_owned),
      Instruction::LocalGet(future),
      Instruction::LocalGet(future_result),
      Instruction::Call(future_read_idx),
      Instruction::LocalTee(future_status),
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
      Instruction::LocalSet(future_status),
      Instruction::LocalGet(future),
      Instruction::I32Const(0),
      Instruction::Call(w_join),
      Instruction::End,
      Instruction::LocalGet(future_status),
      Instruction::I32Eqz,
      Instruction::LocalGet(future_result),
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::LocalGet(valid),
      Instruction::I32And,
      Instruction::LocalGet(done),
      Instruction::I32And,
      Instruction::LocalSet(valid),
      Instruction::LocalGet(future_status),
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
      Instruction::LocalGet(stream_owned),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(stream),
      Instruction::Call(stream_drop_idx),
      Instruction::End,
      Instruction::LocalGet(future),
      Instruction::Call(future_drop_idx),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::LocalGet(fd),
      Instruction::Call(drop_desc_idx),
      Instruction::End,
      Instruction::LocalGet(cur_path),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
    ]);

    // Drain any remaining unpopped queue strings and free all CABI buffers.
    b.extend([
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(q_head),
      Instruction::LocalGet(q_tail),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::LocalGet(queue),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(8),
      Instruction::I32Mul,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(0)),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(q_head),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(q_head),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(queue),
      Instruction::LocalGet(queue_bytes),
      Instruction::Call(free_idx),
      Instruction::LocalGet(opened),
      Instruction::I32Const(12),
      Instruction::Call(free_idx),
      Instruction::LocalGet(pair),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(entries),
      Instruction::I32Const(BATCH_BYTES),
      Instruction::Call(free_idx),
      Instruction::LocalGet(future_result),
      Instruction::I32Const(32),
      Instruction::Call(free_idx),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
    ]);

    // Finalize Result<List<FsPath|String>, String>.
    // Sort entries once in-place with O(n log n) heapsort before optional FsPath wrapping.
    let heap_start = b.i32();
    let heap_len = b.i32();
    let heap_root = b.i32();
    let heap_left = b.i32();
    let heap_right = b.i32();
    let heap_largest = b.i32();
    let heap_largest_str = b.i32();
    let heap_cand_str = b.i32();
    let heap_swap_tmp = b.i32();

    let emit_str_gt = |b: &mut RawFnBuilder, str_a: u32, str_b: u32| {
      b.extend([
        Instruction::LocalGet(str_a),
        Instruction::I32Load(mem_i32(8)),
        Instruction::LocalSet(len_a),
        Instruction::LocalGet(str_b),
        Instruction::I32Load(mem_i32(8)),
        Instruction::LocalTee(len_b),
        Instruction::LocalGet(len_a),
        Instruction::LocalGet(len_b),
        Instruction::LocalGet(len_a),
        Instruction::I32LtU,
        Instruction::Select,
        Instruction::LocalSet(min_len),
        Instruction::LocalGet(len_a),
        Instruction::LocalGet(len_b),
        Instruction::I32GtU,
        Instruction::LocalSet(cmp_ge),
        Instruction::I32Const(0),
        Instruction::LocalSet(ci),
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(ci),
        Instruction::LocalGet(min_len),
        Instruction::I32GeU,
        Instruction::BrIf(1),
        Instruction::LocalGet(str_a),
        Instruction::LocalGet(ci),
        Instruction::I32Add,
        Instruction::I32Load8U(mem_u8(12)),
        Instruction::LocalSet(ba),
        Instruction::LocalGet(str_b),
        Instruction::LocalGet(ci),
        Instruction::I32Add,
        Instruction::I32Load8U(mem_u8(12)),
        Instruction::LocalTee(bb),
        Instruction::LocalGet(ba),
        Instruction::I32Ne,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(ba),
        Instruction::LocalGet(bb),
        Instruction::I32GtU,
        Instruction::LocalSet(cmp_ge),
        Instruction::Br(2),
        Instruction::End,
        Instruction::LocalGet(ci),
        Instruction::I32Const(1),
        Instruction::I32Add,
        Instruction::LocalSet(ci),
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
      ]);
    };

    let emit_sift_down = |b: &mut RawFnBuilder| {
      b.extend([
        Instruction::Block(BlockType::Empty),
        Instruction::Loop(BlockType::Empty),
        Instruction::LocalGet(heap_root),
        Instruction::I32Const(1),
        Instruction::I32Shl,
        Instruction::I32Const(1),
        Instruction::I32Add,
        Instruction::LocalTee(heap_left),
        Instruction::LocalGet(heap_len),
        Instruction::I32GeU,
        Instruction::BrIf(1),
        Instruction::LocalGet(heap_root),
        Instruction::LocalSet(heap_largest),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_root),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::I32Load(mem_i32(16)),
        Instruction::LocalSet(heap_largest_str),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_left),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::I32Load(mem_i32(16)),
        Instruction::LocalSet(heap_cand_str),
      ]);
      emit_str_gt(b, heap_cand_str, heap_largest_str);
      b.extend([
        Instruction::LocalGet(cmp_ge),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(heap_left),
        Instruction::LocalSet(heap_largest),
        Instruction::LocalGet(heap_cand_str),
        Instruction::LocalSet(heap_largest_str),
        Instruction::End,
        Instruction::LocalGet(heap_left),
        Instruction::I32Const(1),
        Instruction::I32Add,
        Instruction::LocalTee(heap_right),
        Instruction::LocalGet(heap_len),
        Instruction::I32LtU,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_right),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::I32Load(mem_i32(16)),
        Instruction::LocalSet(heap_cand_str),
      ]);
      emit_str_gt(b, heap_cand_str, heap_largest_str);
      b.extend([
        Instruction::LocalGet(cmp_ge),
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(heap_right),
        Instruction::LocalSet(heap_largest),
        Instruction::LocalGet(heap_cand_str),
        Instruction::LocalSet(heap_largest_str),
        Instruction::End,
        Instruction::End,
        Instruction::LocalGet(heap_largest),
        Instruction::LocalGet(heap_root),
        Instruction::I32Eq,
        Instruction::BrIf(1),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_root),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::I32Load(mem_i32(16)),
        Instruction::LocalSet(heap_swap_tmp),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_root),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::LocalGet(heap_largest_str),
        Instruction::I32Store(mem_i32(16)),
        Instruction::LocalGet(list_ptr),
        Instruction::LocalGet(heap_largest),
        Instruction::I32Const(3),
        Instruction::I32Shl,
        Instruction::I32Add,
        Instruction::LocalGet(heap_swap_tmp),
        Instruction::I32Store(mem_i32(16)),
        Instruction::LocalGet(heap_largest),
        Instruction::LocalSet(heap_root),
        Instruction::Br(0),
        Instruction::End,
        Instruction::End,
      ]);
    };

    b.extend([
      Instruction::I32Const(res_fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(res_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_hdr),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(valid),
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::LocalSet(heap_len),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32ShrU,
      Instruction::LocalSet(heap_start),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(heap_start),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(heap_start),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalTee(heap_start),
      Instruction::LocalSet(heap_root),
    ]);
    emit_sift_down(&mut b);
    b.extend([
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalSet(heap_len),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(heap_len),
      Instruction::I32Eqz,
      Instruction::BrIf(1),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Load(mem_i32(16)),
      Instruction::LocalSet(heap_swap_tmp),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(heap_len),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(16)),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(heap_len),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(heap_swap_tmp),
      Instruction::I32Store(mem_i32(16)),
      Instruction::I32Const(0),
      Instruction::LocalSet(heap_root),
    ]);
    emit_sift_down(&mut b);
    b.extend([
      Instruction::LocalGet(heap_len),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalSet(heap_len),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(3),
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(0),
      Instruction::LocalSet(wi),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(wi),
      Instruction::LocalGet(count),
      Instruction::I32GeU,
      Instruction::BrIf(1),
      Instruction::I32Const(fsp_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(fsp_ptr),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(fsp_ptr),
      Instruction::I32Const(fsp_layout.kind_and_size),
      Instruction::I32Store(mem_i32(4)),
      Instruction::LocalGet(fsp_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(wi),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::I32Load(mem_i32(16)),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(list_ptr),
      Instruction::LocalGet(wi),
      Instruction::I32Const(3),
      Instruction::I32Shl,
      Instruction::I32Add,
      Instruction::LocalGet(fsp_ptr),
      Instruction::I32Store(mem_i32(16)),
      Instruction::LocalGet(wi),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(wi),
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_ok),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(list_ptr),
      Instruction::I32Store(mem_i32(16)),
      Instruction::Else,
      Instruction::LocalGet(list_ptr),
      Instruction::Call(env.import_offset + FN_RC_DROP),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(res_err),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(res_ptr),
      Instruction::LocalGet(1),
      Instruction::I32Store(mem_i32(16)),
      Instruction::End,
      Instruction::LocalGet(res_ptr),
    ]);
    b.finish()
  }

  pub(super) fn build_wasi_03_cli_run_fn(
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
/// Param 0 = Perceus `DESC_STRING` (`len` at `+8`, UTF-8 bytes at `+12`), Param 1 = `name_ptr`, Param 2 = `name_len`.
pub(super) fn build_wasi_03_route_path_fn() -> Function {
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
