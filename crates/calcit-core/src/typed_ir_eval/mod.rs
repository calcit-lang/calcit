//! Typed Core IR gate and evaluator for Native execution (Stage 2.4).
//!
//! Brings Native execution (`calcit <entry>`, `calcit eval`, `calcit test`) into convergence
//! with Typed Core JS (`calcit js`) and Perceus WASM (`calcit wasm` / `calcit wasi`):
//!
//! 1. **Default Static-Core execution (`Auto`, `0.63.0+`)**: lowers the reachable compiled
//!    program into [`TypedProgram`], prunes definitions to the entry-reachable static closure,
//!    runs [`audit_static_core_ir`], [`optimize_typed_program`], and [`lint_typed_program`].
//!    Clean Static-Core programs execute directly through [`TypedIrEvaluator`]; programs that
//!    use open-dynamic, opaque, or host-boundary features transparently fall back to the legacy
//!    AST evaluator *before* any side effects run.
//! 2. **Strict gate (`--strict-typed-ir` / `CALCIT_NATIVE_TYPED_IR=1`)**: hard-fails with an
//!    explicit `E_NATIVE_TYPED_IR` / `E_NATIVE_TYPED_IR` diagnostic instead of
//!    falling back to legacy AST evaluation.
//! 3. **Explicit opt-out (`CALCIT_NATIVE_TYPED_IR=0`)**: bypasses Typed Core IR completely and
//!    runs on the legacy AST evaluator for debugging/bisection.
//! 4. **Direct evaluator**: executes the verified [`TypedProgram`] directly over the
//!    static-core expression subset (`Literal`, `Local`, `GlobalRef`, `Let`, `Do`, `If`,
//!    `Match`, `CallDirect`, `CallProc`, `CallDynamic`, `CallMethod`, `TraitCall`,
//!    `StructConstruct`, `StructFieldGet`, `StructFieldUpdate`, `EnumConstruct`,
//!    `ListLiteral`, `TupleLiteral`, `TupleNth`, `MapLiteral`, `SetLiteral`,
//!    `TypeValue`, `DynBox`, `AnyBox`, `AnyDowncast`, `Lambda`, `Recur`, `ResetRef`)
//!    with explicit fail-closed diagnostics for `JsHostBoundary`, `Opaque`, and foreign
//!    export/import forms.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::calcit::{CalcitErr, CalcitErrKind};
use crate::call_stack::CallStackList;

mod data_shape;
mod entry;
mod evaluator;
mod fallback_lowering;
#[cfg(test)]
mod tests;

pub use entry::{
  NativeTypedIrAttempt, VerifiedNativeTypedProgram, eval_verified_native_typed_ir, lower_and_verify_native_entry,
  program_has_dynamic_type_defs, program_has_open_family_type, program_has_unresolved_type_slot, run_verified_native_typed_ir,
  try_run_native_typed_ir, verify_static_core_entries_if_eligible, verify_static_core_entry_if_eligible,
};
pub use evaluator::TypedIrEvaluator;

const NATIVE_TYPED_IR_ENV: &str = "CALCIT_NATIVE_TYPED_IR";
const NATIVE_TYPED_IR_ERROR_CODE: &str = "E_NATIVE_TYPED_IR";
const NATIVE_TYPED_IR_UNSUPPORTED_CODE: &str = "E_NATIVE_TYPED_IR";

static NATIVE_TYPED_IR_MODE: AtomicBool = AtomicBool::new(false);
static NATIVE_TYPED_IR_GUARD_COUNT: AtomicUsize = AtomicUsize::new(0);
static NATIVE_TYPED_IR_DISABLED_GUARD_COUNT: AtomicUsize = AtomicUsize::new(0);
static NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Execution mode for Native Typed Core IR evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeTypedIrMode {
  /// Default mode (`0.63.0+`): run Static-Core-clean programs through [`TypedIrEvaluator`],
  /// and transparently fall back to the legacy AST evaluator (before side effects execute)
  /// when lowering, Static-Core audit, or Core Lint rejects open-dynamic / host features.
  Auto,
  /// Strict mode (`--strict-typed-ir`, scoped [`NativeTypedIrGuard`], or `CALCIT_NATIVE_TYPED_IR=1|true`):
  /// hard-fail with `E_NATIVE_TYPED_IR` / `E_NATIVE_TYPED_IR` on non-Static-Core programs.
  Strict,
  /// Explicit opt-out (`CALCIT_NATIVE_TYPED_IR=0|false|no|off`): bypass Typed Core IR and
  /// execute directly on the legacy AST evaluator.
  Disabled,
}

/// Enable or disable strict Native Typed Core IR mode process-wide.
pub fn set_native_typed_ir_mode(enabled: bool) {
  NATIVE_TYPED_IR_MODE.store(enabled, Ordering::SeqCst);
}

/// Resolve the active Native Typed Core IR execution mode.
///
/// Explicit CLI/guard activation (`--strict-typed-ir` / [`NativeTypedIrGuard`]) takes precedence
/// over `CALCIT_NATIVE_TYPED_IR`.
pub fn native_typed_ir_mode() -> NativeTypedIrMode {
  if NATIVE_TYPED_IR_MODE.load(Ordering::SeqCst) || NATIVE_TYPED_IR_GUARD_COUNT.load(Ordering::SeqCst) > 0 {
    return NativeTypedIrMode::Strict;
  }
  if NATIVE_TYPED_IR_DISABLED_GUARD_COUNT.load(Ordering::SeqCst) > 0 {
    return NativeTypedIrMode::Disabled;
  }
  match std::env::var(NATIVE_TYPED_IR_ENV).ok().as_deref() {
    Some("1" | "true" | "TRUE" | "yes" | "YES" | "on" | "ON") => NativeTypedIrMode::Strict,
    Some("0" | "false" | "FALSE" | "no" | "NO" | "off" | "OFF") => NativeTypedIrMode::Disabled,
    _ => NativeTypedIrMode::Auto,
  }
}

/// Returns `true` when strict Native Typed Core IR execution is active via CLI flag
/// (`--strict-typed-ir`), scoped [`NativeTypedIrGuard`], or `CALCIT_NATIVE_TYPED_IR=1|true`.
pub fn native_typed_ir_mode_enabled() -> bool {
  native_typed_ir_mode() == NativeTypedIrMode::Strict
}

/// RAII guard that explicitly disables Native Typed Core IR execution for the current scope,
/// forcing fallback to the legacy AST evaluator unless a strict guard is also active.
pub struct NativeTypedIrDisabledGuard;

impl NativeTypedIrDisabledGuard {
  pub fn enabled() -> Self {
    NATIVE_TYPED_IR_DISABLED_GUARD_COUNT.fetch_add(1, Ordering::SeqCst);
    Self
  }
}

impl Drop for NativeTypedIrDisabledGuard {
  fn drop(&mut self) {
    NATIVE_TYPED_IR_DISABLED_GUARD_COUNT.fetch_sub(1, Ordering::SeqCst);
  }
}

/// RAII guard marking the current scope as a synthetic `calcit eval` wrapper so both
/// default `Auto` mode and `Strict` mode refine the wrapper's undeclared `Dynamic` return
/// schema to its body's synthesized static type.
pub struct NativeTypedIrEvalWrapperGuard;

impl NativeTypedIrEvalWrapperGuard {
  pub fn enabled() -> Self {
    NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.fetch_add(1, Ordering::SeqCst);
    Self
  }
}

impl Drop for NativeTypedIrEvalWrapperGuard {
  fn drop(&mut self) {
    NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.fetch_sub(1, Ordering::SeqCst);
  }
}

/// RAII guard that activates strict Native Typed Core IR mode for the current scope.
///
/// Uses reference counts so overlapping or out-of-order guard drops keep strict mode
/// active until the last guard exits.
pub struct NativeTypedIrGuard {
  is_eval_wrapper: bool,
}

impl NativeTypedIrGuard {
  pub fn enabled() -> Self {
    Self::enabled_with_eval_wrapper(false)
  }

  pub fn enabled_with_eval_wrapper(is_eval_wrapper: bool) -> Self {
    NATIVE_TYPED_IR_GUARD_COUNT.fetch_add(1, Ordering::SeqCst);
    if is_eval_wrapper {
      NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.fetch_add(1, Ordering::SeqCst);
    }
    Self { is_eval_wrapper }
  }
}

impl Drop for NativeTypedIrGuard {
  fn drop(&mut self) {
    NATIVE_TYPED_IR_GUARD_COUNT.fetch_sub(1, Ordering::SeqCst);
    if self.is_eval_wrapper {
      NATIVE_TYPED_IR_EVAL_WRAPPER_COUNT.fetch_sub(1, Ordering::SeqCst);
    }
  }
}

pub(super) fn native_typed_ir_err(kind: CalcitErrKind, msg: impl Into<String>, call_stack: &CallStackList) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(kind, msg.into(), NATIVE_TYPED_IR_ERROR_CODE, call_stack, None)
}

pub(super) fn native_typed_ir_err_at(
  kind: CalcitErrKind,
  msg: impl Into<String>,
  call_stack: &CallStackList,
  location: Option<crate::calcit::NodeLocation>,
) -> CalcitErr {
  CalcitErr::use_msg_stack_location_with_code(kind, msg.into(), NATIVE_TYPED_IR_ERROR_CODE, call_stack, location)
}
