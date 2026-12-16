//! Perceus reference-counting and in-place reuse analysis pass on Typed Core IR.
//!
//! Prepares [`crate::typed_ir::TypedProgram`] for linear-memory WASM execution
//! with deterministic, pause-free reference counting (#3234) without exposing a
//! borrow checker in user syntax:
//!
//! 1. **Heap-vs-Scalar classification** ([`RcOwnershipClass`]): unboxed scalar
//!    types (`Number`, `Numeric`/`Char`, `Bool`, `Tag`, `Unit`, `Nil`, `Never`)
//!    elide all `Dup`/`Drop` traffic.
//! 2. **Backward liveness & exact `Dup`/`Drop` insertion**: inserts `Dup` only
//!    when a `HeapManaged` local remains live after a consuming use, and inserts
//!    `Drop` immediately after a local's last use or on asymmetric `If`/`Match`
//!    branches where it is dead.
//! 3. **In-place reuse (`DropReuse` + `ReuseAlloc`)**: detects last-use nominal
//!    `StructFieldUpdate` (`&struct:assoc` / `&struct:with`) and `Match`-arm
//!    nominal `Enum`/`Struct` reconstructions, lowering them to reuse tokens
//!    that mutate memory in place when `rc == 1` and fall back to fresh
//!    allocation + decrement when `rc > 1`.
//! 4. **Ownership verifier** ([`verify_perceus_program`]): statically verifies
//!    no use-after-drop, no double-drop, no leaked heap locals or reuse tokens,
//!    no RC operations on scalars, and balanced ownership across all branches.

mod borrow_inference;
mod ir;
mod lowering;
mod ownership;
mod reuse;
mod verify;

#[cfg(test)]
mod tests;

pub use ir::{
  ParamOwnership, PerceusDef, PerceusDefKind, PerceusExpr, PerceusExprKind, PerceusFn, PerceusImplDef, PerceusLocal, PerceusMatchArm,
  PerceusMatchPattern, PerceusModule, PerceusParam, PerceusProgram, PerceusStats, PerceusStructFieldUpdate, ReuseAllocKind,
  ReuseLayout, ReuseToken, proc_arg_supports_borrow,
};
pub use lowering::{lower_perceus_fn, lower_perceus_program};
pub use ownership::{RcOwnershipClass, classify_ownership, is_acyclic_ref_payload, ref_payload_cycle_violation};
pub use verify::{PerceusVerifyError, verify_perceus_fn, verify_perceus_program};
