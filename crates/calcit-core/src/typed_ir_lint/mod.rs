//! Independent, self-contained Core Lint type verifier for [`TypedProgram`].
//!
//! Inspired by GHC Core Lint (System FC), this pass operates directly on a
//! lowered [`TypedProgram`] **without** consulting mutable frontend `preprocess`
//! caches or `PROGRAM_CODE_DATA`. It builds an isolated declaration environment
//! from the `TypedProgram` itself plus the immutable bundled `calcit.core`
//! snapshot, then bottom-up synthesizes and checks every definition and
//! expression for:
//!
//! - Zero `Dynamic` / `DynFn` / `AnonymousEnum` type leakage and zero `Opaque` nodes
//! - Lexical scope completeness for `Local` bindings and `Recur` targets
//! - Type Preservation across `Let`, `Do`, `If`, `Match`, `Lambda`, `ResetRef`, and `Function` bodies
//! - Nominal `Struct` construction, field projection, and functional field updates
//! - Nominal `Enum` variant construction, pattern payload bindings, and `Match` exhaustiveness
//! - Direct, dynamic, builtin proc, trait, and method call arity & generic instantiation
//! - Object-safe `DynBox` trait implementation evidence
//! - Closed existential `AnyBox` / `AnyDowncast -> Option<T>` axioms

use std::fmt;

use serde::Serialize;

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

pub use subtype::contains_dynamic_type;

use defs::verify_def;
use env::CoreLintEnv;

/// Classification of type-safety violations reported by Core Lint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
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
    match self {
      Self::DynamicLeakage => "dynamic-leakage",
      Self::OpaqueNode => "opaque-node",
      Self::UnboundLocal => "unbound-local",
      Self::UnresolvedGlobal => "unresolved-global",
      Self::TypeMismatch => "type-mismatch",
      Self::ArityMismatch => "arity-mismatch",
      Self::InvalidStructOp => "invalid-struct-op",
      Self::InvalidEnumOp => "invalid-enum-op",
      Self::InvalidMatch => "invalid-match",
      Self::InvalidTraitOp => "invalid-trait-op",
      Self::InvalidAnyOp => "invalid-any-op",
      Self::InvalidRecur => "invalid-recur",
      Self::JsHostBoundary => "js-host-boundary",
    }
  }
}

impl fmt::Display for CoreLintErrorKind {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

/// Normalize nested CoreLint owners such as `ns/def/<lambda>` back to the
/// owning top-level definition `ns/def` for audit deduplication.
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
    write!(
      f,
      "{}{} [{}]: {}",
      self.owner,
      crate::typed_ir::format_location_suffix_with_origin(self.location.as_ref(), self.location_inherited),
      self.kind,
      self.message
    )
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

/// Alias for [`verify_typed_program`] matching the compiler pipeline gate name.
pub fn verify_typed_ir(program: &TypedProgram) -> Result<CoreLintReport, Vec<CoreLintError>> {
  verify_typed_program(program)
}

/// Run Core Lint across an entire [`TypedProgram`], returning both verification
/// statistics and all collected errors without consulting frontend caches.
pub fn lint_typed_program(program: &TypedProgram) -> (CoreLintReport, Vec<CoreLintError>) {
  lint_typed_program_inner(program, false)
}

/// Run Core Lint across a reachable [`TypedProgram`] for the Typed Core JS backend,
/// allowing `:js-ffi` host boundaries (already checked by `audit_typed_def_for_js`)
/// and sanctioned `(:open :decode)` / closed `:cases` boundaries while enforcing
/// all static type, arity, nominal struct/enum, match, trait, and recur invariants.
pub fn lint_typed_program_for_js(program: &TypedProgram) -> (CoreLintReport, Vec<CoreLintError>) {
  lint_typed_program_inner(program, true)
}

fn lint_typed_program_inner(program: &TypedProgram, js_target_mode: bool) -> (CoreLintReport, Vec<CoreLintError>) {
  let env = CoreLintEnv::build(program);
  let mut report = CoreLintReport::default();
  let mut errors = Vec::new();

  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      report.definitions_checked += 1;
      let owner = format!("{ns}/{name}");
      verify_def(&env, ns.as_ref(), &owner, def, js_target_mode, &mut report, &mut errors);
    }
  }

  for err in &mut errors {
    if err.location.is_none() {
      err.location_inherited = false;
    }
  }

  (report, errors)
}

/// Independently type-check an entire [`TypedProgram`] bottom-up without
/// consulting frontend `preprocess` caches.
pub fn verify_typed_program(program: &TypedProgram) -> Result<CoreLintReport, Vec<CoreLintError>> {
  let (report, errors) = lint_typed_program(program);
  if errors.is_empty() { Ok(report) } else { Err(errors) }
}
