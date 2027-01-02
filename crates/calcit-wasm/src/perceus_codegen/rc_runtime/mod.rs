//! Perceus reference-counting allocator, heap runtime helpers, structural equality/hash
//! dispatchers, numeric/WASI helpers, and dynamic vtable trampolines.

use super::*;

mod alloc_rc;
mod collections_rt;
mod dispatch_eq;
mod dispatch_hash;
mod hamt_rt;
mod math_io;

pub(super) use alloc_rc::*;
pub(super) use collections_rt::*;
pub(super) use dispatch_eq::*;
pub(super) use dispatch_hash::*;
pub(super) use hamt_rt::*;
pub(super) use math_io::*;

/// Emits `local = local + 1` for an `i32` loop counter in a raw [`Function`].
fn emit_fn_inc_i32(f: &mut Function, local: u32) {
  f.instruction(&Instruction::LocalGet(local));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(local));
}

/// Emits `$rc_drop(ptr)` in a raw [`Function`].
fn emit_fn_rc_drop(f: &mut Function, ptr: u32) {
  f.instruction(&Instruction::LocalGet(ptr));
  f.instruction(&Instruction::Call(FN_RC_DROP));
}

/// Emits `local = local + 1` for an `i32` loop counter in a [`FnCodegen`].
fn emit_cg_inc_i32(cg: &mut FnCodegen<'_>, local: u32) {
  cg.emit(Instruction::LocalGet(local));
  cg.emit(Instruction::I32Const(1));
  cg.emit(Instruction::I32Add);
  cg.emit(Instruction::LocalSet(local));
}
