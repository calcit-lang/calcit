use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{CompileEnv, FN_ALLOC, FN_STR_FROM_RODATA, mem_i32, mem_u8};

use super::super::{ComponentModulePlan, READ_STDIN_ERR_MSG, RawFnBuilder, WASI_TEXT_FILE_LIMIT};

impl ComponentModulePlan {
  /// Read bounded stream (stdin or file) into CABI `(ptr, len)` pair at `out_pair`.
  #[allow(clippy::too_many_arguments)]
  pub(super) fn emit_wasi_03_stream_read_body(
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
  pub(in super::super) fn build_wasi_03_read_stdin_fn(&self, env: &CompileEnv<'_>) -> Function {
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

  /// `read-stdin-line() -> Option<String>` on WASI 0.3.1.
  /// Reads 1 byte at a time until `\n` or EOF so subsequent calls do not lose buffered bytes.
  pub(in super::super) fn build_wasi_03_read_stdin_line_fn(&self, env: &CompileEnv<'_>) -> Function {
    let m = "wasi:cli/stdin@0.3.1";
    let read_via = self.imp(m, "read-via-stream");
    let s_read = self.imp(m, "[async-lower][stream-read-0]read-via-stream");
    let s_drop = self.imp(m, "[stream-drop-readable-0]read-via-stream");
    let f_drop = self.imp(m, "[future-drop-readable-1]read-via-stream");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let ws_wait = self.imp("$root", "[waitable-set-wait]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let w_join = self.imp("$root", "[waitable-join]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let utf8_idx = self.fn_utf8_valid.expect("utf8_valid");
    let str_copy_idx = self.fn_str_from_cabi.expect("str_from_cabi");
    let opt_layout = self.opt_string_layout.as_ref().expect("Option<String> layout");
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
    let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
    let some_off = 16u64;
    let opt_hdr = opt_layout.kind_and_size;

    let mut b = RawFnBuilder::new(0);
    let pair = b.i32();
    let event = b.i32();
    let data = b.i32();
    let data_cap = b.i32();
    let new_cap = b.i32();
    let stream = b.i32();
    let future = b.i32();
    let ws = b.i32();
    let count = b.i32();
    let status = b.i32();
    let kind = b.i32();
    let progress = b.i32();
    let done = b.i32();
    let found_nl = b.i32();
    let payload_str = b.i32();
    let out_opt = b.i32();

    b.extend([
      Instruction::I32Const(256),
      Instruction::LocalSet(data_cap),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::LocalGet(data_cap),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(data),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(pair),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(8),
      Instruction::I32Const(8),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(event),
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
      Instruction::I32Const(0),
      Instruction::LocalSet(found_nl),
      Instruction::Block(BlockType::Empty),
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(done),
      Instruction::BrIf(1),
      // Grow buffer if full.
      Instruction::LocalGet(count),
      Instruction::LocalGet(data_cap),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(data_cap),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
      Instruction::I32GeU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(data_cap),
      Instruction::I32Const(1),
      Instruction::I32Shl,
      Instruction::LocalTee(new_cap),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::I32Const(WASI_TEXT_FILE_LIMIT),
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
      // Read 1 byte into data[count].
      Instruction::LocalGet(stream),
      Instruction::LocalGet(data),
      Instruction::LocalGet(count),
      Instruction::I32Add,
      Instruction::I32Const(1),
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
      Instruction::LocalSet(progress),
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      // Stream dropped (EOF)
      Instruction::I32Const(1),
      Instruction::LocalSet(done),
      Instruction::Else,
      Instruction::LocalGet(kind),
      Instruction::I32Eqz,
      Instruction::LocalGet(progress),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(data),
      Instruction::LocalGet(count),
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(0x0a),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      // Strip trailing '\r' if present before '\n'
      Instruction::LocalGet(count),
      Instruction::I32Const(0),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(data),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::I32Add,
      Instruction::I32Load8U(mem_u8(0)),
      Instruction::I32Const(0x0d),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32Sub,
      Instruction::LocalSet(count),
      Instruction::End,
      Instruction::End,
      Instruction::I32Const(1),
      Instruction::LocalSet(found_nl),
      Instruction::I32Const(1),
      Instruction::LocalSet(done),
      Instruction::Else,
      Instruction::LocalGet(count),
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::LocalSet(count),
      Instruction::End,
      Instruction::End,
      Instruction::End,
      Instruction::Br(0),
      Instruction::End,
      Instruction::End,
      // Cleanup WASI handles & scratch buffers.
      Instruction::LocalGet(stream),
      Instruction::Call(s_drop),
      Instruction::LocalGet(future),
      Instruction::Call(f_drop),
      Instruction::LocalGet(ws),
      Instruction::Call(ws_drop),
      Instruction::LocalGet(pair),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      Instruction::LocalGet(event),
      Instruction::I32Const(8),
      Instruction::Call(free_idx),
      // Allocate Option<String>.
      Instruction::I32Const(opt_layout.total_bytes),
      Instruction::Call(env.import_offset + FN_ALLOC),
      Instruction::LocalTee(out_opt),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(0)),
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(opt_hdr),
      Instruction::I32Store(mem_i32(4)),
      // EOF with 0 bytes -> Option :none
      Instruction::LocalGet(found_nl),
      Instruction::I32Eqz,
      Instruction::LocalGet(count),
      Instruction::I32Eqz,
      Instruction::I32And,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(data),
      Instruction::LocalGet(data_cap),
      Instruction::Call(free_idx),
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(none_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::Else,
      // Validate UTF-8 and copy to Perceus String.
      Instruction::LocalGet(data),
      Instruction::LocalGet(count),
      Instruction::Call(utf8_idx),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(data),
      Instruction::LocalGet(data_cap),
      Instruction::Call(free_idx),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(data),
      Instruction::LocalGet(count),
      Instruction::Call(str_copy_idx),
      Instruction::LocalSet(payload_str),
      Instruction::LocalGet(data),
      Instruction::LocalGet(data_cap),
      Instruction::Call(free_idx),
      Instruction::LocalGet(out_opt),
      Instruction::I32Const(some_idx),
      Instruction::I32Store(mem_i32(8)),
      Instruction::LocalGet(out_opt),
      Instruction::LocalGet(payload_str),
      Instruction::I32Store(mem_i32(some_off)),
      Instruction::End,
      Instruction::LocalGet(out_opt),
    ]);
    b.finish()
  }
}
