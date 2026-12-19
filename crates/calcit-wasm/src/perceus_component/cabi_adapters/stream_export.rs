//! Async `stream<T>` Canonical ABI export adapters (`[async-lift]`, `[callback]`, `[post-return]`).

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{CompileEnv, mem_i32};

use super::super::cabi_types::CabiExportAdapter;
use super::super::{ComponentModulePlan, RawFnBuilder};

impl ComponentModulePlan {
  /// Build `[step, entry, callback]` stackless Canonical ABI functions for a scoped
  /// async `ReadableByteStream` Component export (`[async-lift]` + `[callback][async-lift]`).
  pub(in crate::perceus_component) fn build_cabi_stream_export_fns(
    &self,
    adapter: &CabiExportAdapter,
    env: &CompileEnv<'_>,
  ) -> [Function; 3] {
    const STREAM_STATE_HANDLE: u64 = 0;
    const STREAM_STATE_WAITABLE_SET: u64 = 4;
    const STREAM_STATE_CHUNK_PTR: u64 = 8;
    const STREAM_STATE_TOTAL: u64 = 12;
    const STREAM_STATE_CANCEL_REQUESTED: u64 = 16;
    const STREAM_STATE_SIZE: i32 = 20;

    let sc = adapter.stream_consumer.as_ref().expect("stream consumer");
    let handler_idx = env.user_fns[&(sc.handler_ns.clone(), sc.handler_def.clone())].func_idx;
    let task_ret_idx = adapter.task_return_import_idx.expect("stream task_return");
    let ws_new = self.imp("$root", "[waitable-set-new]");
    let w_join = self.imp("$root", "[waitable-join]");
    let ws_drop = self.imp("$root", "[waitable-set-drop]");
    let ctx_get = self.imp("$root", "[context-get-0]");
    let ctx_set = self.imp("$root", "[context-set-0]");
    let task_cancel = self.imp("[export]$root", "[task-cancel]");
    let realloc_idx = self.fn_cabi_realloc.expect("cabi_realloc");
    let free_idx = self.fn_cabi_free.expect("cabi_free");
    let buf_copy_idx = self.fn_buf_from_cabi.expect("buf_from_cabi");

    let emit_cleanup = |b: &mut RawFnBuilder, state_loc: u32| {
      b.extend([
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
        Instruction::I32Const(0),
        Instruction::Call(w_join),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
        Instruction::Call(sc.stream_drop_readable_idx),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
        Instruction::Call(ws_drop),
        Instruction::I32Const(0),
        Instruction::Call(ctx_set),
        Instruction::LocalGet(state_loc),
        Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
        Instruction::I32Const(sc.max_chunk_bytes as i32),
        Instruction::Call(free_idx),
        Instruction::LocalGet(state_loc),
        Instruction::I32Const(STREAM_STATE_SIZE),
        Instruction::Call(free_idx),
      ]);
    };

    let emit_task_ret = |b: &mut RawFnBuilder, disc: i32, err_var: i32| {
      b.extend([
        Instruction::I32Const(disc),
        Instruction::I32Const(err_var),
        Instruction::Call(task_ret_idx),
        Instruction::I32Const(0),
        Instruction::Return,
      ]);
    };

    // 1. `step(state: i32, return_code: i32) -> i32`
    let mut sb = RawFnBuilder::new(2);
    let kind = sb.i32();
    let count = sb.i32();
    let total = sb.i32();
    let continue_reading = sb.i32();
    let read_len = sb.i32();
    sb.extend([
      Instruction::Loop(BlockType::Empty),
      Instruction::LocalGet(1),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::I32Const(4),
      Instruction::I32Shl,
      Instruction::I32Const(2),
      Instruction::I32Or,
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::I32Const(0x0f),
      Instruction::I32And,
      Instruction::LocalTee(kind),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::I32Const(4),
      Instruction::I32ShrU,
      Instruction::LocalSet(count),
      Instruction::I32Const(1),
      Instruction::LocalSet(continue_reading),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalSet(total),
      Instruction::LocalGet(count),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 0, 0);
    sb.extend([
      Instruction::Else,
      Instruction::LocalGet(total),
      Instruction::LocalGet(count),
      Instruction::I32Add,
      Instruction::LocalTee(total),
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 1, sc.total_limit_variant as i32);
    sb.extend([
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::LocalGet(total),
      Instruction::I32Store(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(count),
      Instruction::Call(buf_copy_idx),
      Instruction::Call(handler_idx),
      Instruction::LocalTee(continue_reading),
      Instruction::I32Const(1),
      Instruction::I32GtU,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::End,
      Instruction::LocalGet(kind),
      Instruction::I32Const(1),
      Instruction::I32Eq,
      Instruction::LocalGet(continue_reading),
      Instruction::I32Eqz,
      Instruction::I32Or,
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut sb, 0);
    emit_task_ret(&mut sb, 0, 0);
    sb.extend([
      Instruction::End,
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::LocalGet(total),
      Instruction::I32Sub,
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::I32LtU,
      Instruction::If(BlockType::Result(ValType::I32)),
      Instruction::I32Const(sc.max_total_bytes as i32),
      Instruction::LocalGet(total),
      Instruction::I32Sub,
      Instruction::I32Const(1),
      Instruction::I32Add,
      Instruction::Else,
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::End,
      Instruction::LocalSet(read_len),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::LocalGet(0),
      Instruction::I32Load(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(read_len),
      Instruction::Call(sc.stream_read_idx),
      Instruction::LocalSet(1),
      Instruction::Br(0),
      Instruction::End,
      Instruction::Unreachable,
    ]);

    // 2. `entry(handle: i32) -> i32`
    let mut eb = RawFnBuilder::new(1);
    let state = eb.i32();
    let ws = eb.i32();
    let chunk_ptr = eb.i32();
    if let Some(init_idx) = env.init_globals_func_idx {
      eb.emit(Instruction::Call(init_idx));
    }
    eb.extend([
      Instruction::Call(ws_new),
      Instruction::LocalSet(ws),
      Instruction::LocalGet(0),
      Instruction::LocalGet(ws),
      Instruction::Call(w_join),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(1),
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(chunk_ptr),
      Instruction::I32Const(0),
      Instruction::I32Const(0),
      Instruction::I32Const(4),
      Instruction::I32Const(STREAM_STATE_SIZE),
      Instruction::Call(realloc_idx),
      Instruction::LocalSet(state),
      Instruction::LocalGet(state),
      Instruction::LocalGet(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::LocalGet(state),
      Instruction::LocalGet(ws),
      Instruction::I32Store(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::LocalGet(state),
      Instruction::LocalGet(chunk_ptr),
      Instruction::I32Store(mem_i32(STREAM_STATE_CHUNK_PTR)),
      Instruction::LocalGet(state),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_TOTAL)),
      Instruction::LocalGet(state),
      Instruction::I32Const(0),
      Instruction::I32Store(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::LocalGet(state),
      Instruction::Call(ctx_set),
      Instruction::LocalGet(state),
      Instruction::LocalGet(0),
      Instruction::LocalGet(chunk_ptr),
      Instruction::I32Const(sc.max_chunk_bytes as i32),
      Instruction::Call(sc.stream_read_idx),
      Instruction::Call(sc.step_func_idx),
    ]);

    // 3. `callback(event_code: i32, p1: i32, p2: i32) -> i32`
    let mut cb = RawFnBuilder::new(3);
    let cb_state = cb.i32();
    let cancel_status = cb.i32();
    cb.extend([
      Instruction::Call(ctx_get),
      Instruction::LocalTee(cb_state),
      Instruction::I32Eqz,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::If(BlockType::Empty),
    ]);
    emit_cleanup(&mut cb, cb_state);
    cb.extend([
      Instruction::Call(task_cancel),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Const(6),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cb_state),
      Instruction::I32Const(1),
      Instruction::I32Store(mem_i32(STREAM_STATE_CANCEL_REQUESTED)),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::Call(sc.stream_cancel_read_idx),
      Instruction::LocalTee(cancel_status),
      Instruction::I32Const(-1),
      Instruction::I32Eq,
      Instruction::If(BlockType::Empty),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_WAITABLE_SET)),
      Instruction::I32Const(4),
      Instruction::I32Shl,
      Instruction::I32Const(2),
      Instruction::I32Or,
      Instruction::Return,
      Instruction::End,
    ]);
    emit_cleanup(&mut cb, cb_state);
    cb.extend([
      Instruction::Call(task_cancel),
      Instruction::I32Const(0),
      Instruction::Return,
      Instruction::End,
      Instruction::LocalGet(0),
      Instruction::I32Const(2),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(1),
      Instruction::LocalGet(cb_state),
      Instruction::I32Load(mem_i32(STREAM_STATE_HANDLE)),
      Instruction::I32Ne,
      Instruction::If(BlockType::Empty),
      Instruction::Unreachable,
      Instruction::End,
      Instruction::LocalGet(cb_state),
      Instruction::LocalGet(2),
      Instruction::Call(sc.step_func_idx),
    ]);

    [sb.finish(), eb.finish(), cb.finish()]
  }
}
