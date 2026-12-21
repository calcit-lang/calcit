//! Explicit layer classification and target-aware Static Portable Core checking (#3151).
//!
//! Calcit separates cross-target portable semantics (`StaticCore`) from
//! target-specific host boundaries (`JsFfiBoundary`, `WasiHostBoundary`,
//! `NativeFfiBoundary`) and compile-time syntax transformations
//! (`CompileTimeMacro`).
//!
//! This module serves two purposes:
//! 1. Classify definitions, builtins, and type boundaries for `calcit query`
//!    and compiler diagnostics.
//! 2. Enforce `--static-core` portable validation during preprocessing so shared
//!    business/contract namespaces cannot mix in JS/WASI/Native host primitives,
//!    unproven `Dynamic`, or runtime reflection.

mod classification;
mod policy;
mod validation;

#[cfg(test)]
mod policy_tests;
#[cfg(test)]
mod tests;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
use classification::classify_schema_boundary;
use classification::{CORE_METADATA_INDEX, TypeBoundaryHit, classify_type_ref_name, core_builtin_layer, scan_type_boundary};
pub use classification::{classify_code_entry, classify_special_builtin};

use policy::is_defref_source;
pub(super) use policy::reject_local_nominal_declarations_in_definition;
pub(crate) use policy::{check_dynamic_boundary_policy, check_removed_try_error};

#[cfg(test)]
pub(crate) use validation::find_non_static_core_type_reason;
pub(super) use validation::{
  check_js_ffi_operation, check_js_syntax_proc, check_proc_reference, check_resolved_reference, check_unsafe_coerce,
  validate_definition,
};
#[cfg(test)]
use validation::{find_non_static_core_fn_reason, is_forbidden_core_reflection_or_open_name};
use validation::{is_deftype_source, is_nominal_type_declaration};

pub const STATIC_CORE_BOUNDARY_ERROR: &str = "E_STATIC_CORE_BOUNDARY";
pub const DYNAMIC_POLICY: &str = "dynamic";
pub const DYNAMIC_BOUNDARY_WARNING: &str = "W_DYNAMIC_BOUNDARY_REQUIRED";
pub const DYNAMIC_BOUNDARY_ERROR: &str = "E_DYNAMIC_BOUNDARY_REQUIRED";
/// Blocking compile-time error emitted when user code uses retired `try`
/// outside `calcit.core`, `calcit.test`, and `:tests` expressions (removed in 0.65.0).
pub const REMOVED_TRY_ERROR: &str = "E_REMOVED_SYNTAX";
/// Error code for local non-top-level nominal declarations (`defstruct`/`defenum`/`defunion`/`impl-traits`)
/// inside function bodies or local expressions (removed in 0.63.0).
pub const LOCAL_NOMINAL_FORBIDDEN_ERROR: &str = "E_STATIC_CORE_BOUNDARY";

static STATIC_CORE_MODE: AtomicBool = AtomicBool::new(false);
static STATIC_CORE_GUARD_STATE: Mutex<StaticCoreGuardState> = Mutex::new(StaticCoreGuardState {
  active_count: 0,
  saved_mode: false,
});

struct StaticCoreGuardState {
  active_count: usize,
  saved_mode: bool,
}

/// Enable or disable target-aware portable Static Core validation globally.
pub fn set_static_core_mode(enabled: bool) {
  STATIC_CORE_MODE.store(enabled, Ordering::SeqCst);
}

/// Whether portable Static Core validation is active.
pub fn static_core_mode() -> bool {
  STATIC_CORE_MODE.load(Ordering::Relaxed)
}

/// RAII guard for temporarily enabling portable Static Core validation.
pub struct StaticCoreModeGuard(());

impl StaticCoreModeGuard {
  pub fn enabled() -> Self {
    let mut state = STATIC_CORE_GUARD_STATE.lock().expect("static core guard mutex");
    if state.active_count == 0 {
      state.saved_mode = STATIC_CORE_MODE.swap(true, Ordering::SeqCst);
    } else {
      STATIC_CORE_MODE.store(true, Ordering::SeqCst);
    }
    state.active_count += 1;
    Self(())
  }
}

impl Drop for StaticCoreModeGuard {
  fn drop(&mut self) {
    let mut state = STATIC_CORE_GUARD_STATE.lock().expect("static core guard mutex");
    state.active_count = state.active_count.saturating_sub(1);
    if state.active_count == 0 {
      STATIC_CORE_MODE.store(state.saved_mode, Ordering::SeqCst);
    }
  }
}

/// Architectural layer of a Calcit definition, primitive, or type boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ApiLayer {
  StaticCore,
  DynamicBoundary,
  JsFfiBoundary,
  WasiHostBoundary,
  CompileTimeMacro,
  NativeFfiBoundary,
}

impl ApiLayer {
  /// Stable kebab-case identifier used across CLI structured outputs and docs.
  pub fn as_str(self) -> &'static str {
    match self {
      Self::StaticCore => "static-core",
      Self::DynamicBoundary => "dynamic-boundary",
      Self::JsFfiBoundary => "js-ffi-boundary",
      Self::WasiHostBoundary => "wasi-host-boundary",
      Self::CompileTimeMacro => "compile-time-macro",
      Self::NativeFfiBoundary => "native-ffi-boundary",
    }
  }
}

fn layer_priority(layer: ApiLayer) -> u8 {
  match layer {
    ApiLayer::JsFfiBoundary | ApiLayer::WasiHostBoundary | ApiLayer::NativeFfiBoundary => 4,
    ApiLayer::CompileTimeMacro => 3,
    ApiLayer::DynamicBoundary => 2,
    ApiLayer::StaticCore => 1,
  }
}

fn merge_layer(current: Option<ApiLayer>, next: Option<ApiLayer>) -> Option<ApiLayer> {
  match (current, next) {
    (Some(a), Some(b)) => Some(if layer_priority(a) >= layer_priority(b) { a } else { b }),
    (Some(a), None) => Some(a),
    (None, Some(b)) => Some(b),
    (None, None) => None,
  }
}

fn ffi_metadata_is_js(ffi: &cirru_edn::Edn) -> bool {
  crate::snapshot::ffi_metadata_value(ffi, "js").is_some()
    || crate::snapshot::ffi_metadata_is_external_object(ffi)
    || crate::snapshot::ffi_metadata_is_external_union(ffi)
}
