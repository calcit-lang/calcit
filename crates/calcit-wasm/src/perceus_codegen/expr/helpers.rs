//! Shared low-level WASM instruction emission helpers for expression lowering.

use super::*;

impl<'a> FnCodegen<'a> {
  /// Allocates a new local of type `vt` and emits `local.set` into it.
  pub(super) fn alloc_set(&mut self, vt: ValType) -> u32 {
    let local = self.alloc_local(vt);
    self.emit(Instruction::LocalSet(local));
    local
  }

  /// Emits `rc_dup(ptr)`.
  pub(super) fn emit_dup_ptr(&mut self, ptr: u32) {
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::Call(FN_RC_DUP));
  }

  /// Emits `rc_drop(ptr)`.
  pub(super) fn emit_drop_ptr(&mut self, ptr: u32) {
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
  }

  /// Allocates a heap object of `total_bytes` into existing local `ptr` and writes `kind_and_size` at header offset 4.
  pub(super) fn emit_alloc_header_into(&mut self, ptr: u32, total_bytes: i32, kind_and_size: i32) {
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
  }

  /// Allocates a new `i32` local, allocates a heap object of `total_bytes`, writes `kind_and_size` at offset 4, and returns the local.
  pub(super) fn emit_alloc_header(&mut self, total_bytes: i32, kind_and_size: i32) -> u32 {
    let ptr = self.alloc_local(ValType::I32);
    self.emit_alloc_header_into(ptr, total_bytes, kind_and_size);
    ptr
  }
}
