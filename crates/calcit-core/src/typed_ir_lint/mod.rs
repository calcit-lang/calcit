//! Core IR Invariant Verifier for [`TypedProgram`].
//!
//! Calcit follows a Koka-inspired two-layer elaboration pipeline:
//! 1. **Surface Elaboration (`runner::preprocess` + `typed_ir::lower_*` + `typed_ir::desugar`)**:
//!    owns source AST syntax diagnostics, bidirectional/contextual type inference,
//!    expected-type propagation, syntactic desugaring into canonical Core IR, and
//!    user-facing error reporting.
//! 2. **Core IR Invariant Verifier (`typed_ir_lint`)**:
//!    verifies structural invariants on lowered, desugared, and optionally
//!    [`crate::typed_ir_opt`]-transformed [`TypedProgram`]s without consulting
//!    mutable frontend `preprocess` caches or `PROGRAM_CODE_DATA`:
//!    - local scope binding and slot index bounds (`UnboundLocal`, `InvalidRecur`,
//!      duplicate parameters);
//!    - absence of unlowered `Opaque` nodes and closure of global, method, and
//!      trait dispatch (`OpaqueNode`, `UnresolvedGlobal`, `InvalidTraitOp`);
//!    - `Never` propagation and `match` exhaustiveness / variant & payload checks
//!      (`InvalidMatch`, `InvalidEnumOp`, `InvalidStructOp`);
//!    - open-dynamic containment and JS host boundary isolation
//!      (`DynamicLeakage`, `JsHostBoundary` via [`lint_typed_program`] vs.
//!      [`lint_typed_program_for_js`]);
//!    - nominal, closure, effect, and `Any` (`type_key`/`type_hash`) contract
//!      closure (`TypeMismatch`, `ArityMismatch`, `InvalidAnyOp`).

use std::fmt;

use serde::Serialize;

use crate::calcit::CalcitTypeAnnotation;
use crate::typed_ir::TypedProgram;

mod calls;
mod defs;
mod env;
mod expr;
mod generics;
mod match_check;
mod methods;
mod narrowing;
mod procs;
mod stdlib;
mod subtype;

#[cfg(test)]
mod tests;

use defs::{LintCtx, Linter};
use env::CoreLintEnv;

/// Recursively check whether a type annotation contains `Dynamic`.
pub fn contains_dynamic_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.contains_dynamic()
}

/// Classification of type-safety violations reported by Core Lint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, strum_macros::IntoStaticStr)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum CoreLintErrorKind {
  DynamicLeakage,
  OpaqueNode,
  UnboundLocal,
  UnresolvedGlobal,
  TypeMismatch,
  ArityMismatch,
  InvalidStructOp,
  InvalidEnumOp,
  InvalidMatch,
  InvalidTraitOp,
  InvalidAnyOp,
  InvalidRecur,
  JsHostBoundary,
}

impl CoreLintErrorKind {
  pub fn as_str(self) -> &'static str {
    self.into()
  }
}

impl fmt::Display for CoreLintErrorKind {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

/// Normalize nested CoreLint owners such as `ns/def/<lambda>` back to `ns/def`.
pub fn normalize_core_lint_owner(mut owner: &str) -> &str {
  while let Some(stripped) = owner.strip_suffix("/<lambda>") {
    owner = stripped;
  }
  owner
}

/// One type verification error produced by [`verify_typed_program`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CoreLintError {
  pub owner: String,
  pub kind: CoreLintErrorKind,
  pub message: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub location: Option<crate::calcit::NodeLocation>,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub location_inherited: bool,
}

impl fmt::Display for CoreLintError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let loc = crate::typed_ir::format_location_suffix_with_origin(self.location.as_ref(), self.location_inherited);
    write!(f, "{}{loc} [{}]: {}", self.owner, self.kind, self.message)
  }
}

impl std::error::Error for CoreLintError {}

/// Verification statistics returned when a [`TypedProgram`] passes Core Lint.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CoreLintReport {
  pub definitions_checked: usize,
  pub functions_checked: usize,
  pub expressions_checked: usize,
}

pub fn verify_typed_ir(program: &TypedProgram) -> Result<CoreLintReport, Vec<CoreLintError>> {
  verify_typed_program(program)
}
pub fn lint_typed_program(program: &TypedProgram) -> (CoreLintReport, Vec<CoreLintError>) {
  lint_typed_program_inner(program, false)
}
pub fn lint_typed_program_for_js(program: &TypedProgram) -> (CoreLintReport, Vec<CoreLintError>) {
  lint_typed_program_inner(program, true)
}

fn lint_typed_program_inner(program: &TypedProgram, js_target_mode: bool) -> (CoreLintReport, Vec<CoreLintError>) {
  let env = CoreLintEnv::build(program);
  let (mut report, mut errors) = (CoreLintReport::default(), Vec::new());
  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      report.definitions_checked += 1;
      let owner = format!("{ns}/{name}");
      let ctx = LintCtx::new_root(&env, ns.as_ref(), &owner, js_target_mode);
      Linter {
        ctx,
        report: &mut report,
        errors: &mut errors,
      }
      .verify_def(def);
    }
  }
  errors
    .iter_mut()
    .filter(|e| e.location.is_none())
    .for_each(|e| e.location_inherited = false);
  (report, errors)
}

pub fn verify_typed_program(program: &TypedProgram) -> Result<CoreLintReport, Vec<CoreLintError>> {
  let (report, errors) = lint_typed_program(program);
  if errors.is_empty() { Ok(report) } else { Err(errors) }
}
