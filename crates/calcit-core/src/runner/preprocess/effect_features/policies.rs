//! Feature policy constants, diagnostic codes, and effect/trap classification
//! tables for `:state`, `:io`, `:dbg`, `:global-state`, `:trap`, and `:ambient-io`.

use std::collections::HashSet;

use crate::calcit::{Calcit, CalcitImport, CalcitProc, CalcitSyntax, CalcitTypeAnnotation};
use crate::program;
use crate::snapshot::FeaturePolicy;

pub(crate) const STATE_FEATURE: &str = "state";
pub(crate) const IO_FEATURE: &str = "io";
pub(crate) const DBG_POLICY: &str = "dbg";
pub(crate) const GLOBAL_STATE_POLICY: &str = "global-state";
pub(crate) const TRAP_POLICY: &str = "trap";
pub(crate) const AMBIENT_IO_POLICY: &str = "ambient-io";

pub const STATE_FEATURE_WARNING: &str = "W_STATE_FEATURE_REQUIRED";
pub const STATE_FEATURE_ERROR: &str = "E_STATE_FEATURE_REQUIRED";
pub const IO_FEATURE_WARNING: &str = "W_IO_FEATURE_REQUIRED";
pub const IO_FEATURE_ERROR: &str = "E_IO_FEATURE_REQUIRED";
pub const DBG_IN_ENTRY_WARNING: &str = "W_DBG_IN_ENTRY";
pub const DBG_IN_ENTRY_ERROR: &str = "E_DBG_IN_ENTRY";
pub const GLOBAL_STATE_WARNING: &str = "W_GLOBAL_STATE_POLICY";
pub const GLOBAL_STATE_ERROR: &str = "E_GLOBAL_STATE_POLICY";
/// Reuses existing orthogonal codes (`W_PREPROCESS` / `E_STATIC_CORE_BOUNDARY`)
/// for `:feature-policy (:trap :warn|:error)` and `(:ambient-io :warn|:error)`.
pub const TRAP_POLICY_WARNING: &str = "W_PREPROCESS";
pub const TRAP_POLICY_ERROR: &str = super::super::static_core::STATIC_CORE_BOUNDARY_ERROR;
pub const AMBIENT_IO_POLICY_WARNING: &str = "W_PREPROCESS";
pub const AMBIENT_IO_POLICY_ERROR: &str = super::super::static_core::STATIC_CORE_BOUNDARY_ERROR;

pub(super) const DBG_PRINT_DEF: &str = "&dbg-print";

/// Policy for `:state` / `:io` when the entry does not mention them.
/// Since 0.43.0 a missing declaration fails the check; an entry can still
/// opt back into `:warn` or `:allow` through `:feature-policy`.
const DEFAULT_EFFECT_POLICY: FeaturePolicy = FeaturePolicy::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Effect {
  State,
  Io,
}

impl Effect {
  pub(super) fn feature(self) -> &'static str {
    match self {
      Self::State => STATE_FEATURE,
      Self::Io => IO_FEATURE,
    }
  }

  pub(super) fn codes(self) -> (&'static str, &'static str) {
    match self {
      Self::State => (STATE_FEATURE_WARNING, STATE_FEATURE_ERROR),
      Self::Io => (IO_FEATURE_WARNING, IO_FEATURE_ERROR),
    }
  }

  pub(super) fn policy(self) -> FeaturePolicy {
    program::configured_feature_policy(self.feature()).unwrap_or(DEFAULT_EFFECT_POLICY)
  }
}

/// Effect of a runtime proc used directly in a function body.
pub(crate) fn proc_effect(proc: &CalcitProc) -> Option<Effect> {
  use CalcitProc::*;
  match proc {
    AtomDeref => Some(Effect::State),
    GenerateId | NativeResetGenSymIndex => Some(Effect::State),
    NativeDisplayStack
    | GetEnv
    | GetArgs
    | NativeCwd
    | NativeEnvMap
    | NativeStdinTty
    | NativeStdoutTty
    | NativeReadStdinLine
    | ReadFile
    | NativeFsReadBytes
    | NativeFsReadText
    | NativeFsExists
    | NativeReadStdinText
    | NativeFsReadDir
    | ReadDir
    | WriteFile
    | NativeFsWriteBytes
    | NativeFsWriteText
    | NativeFsCreateDirAll
    | NativeFsRemoveFile
    | NativeFsRename
    | UnixTimeMs
    | MonotonicTimeMs
    | NativeWaitMs
    | NativeSecureRandomBytes
    | Quit => Some(Effect::Io),
    _ => None,
  }
}

/// Effectful procedures registered by the native host.
pub(crate) fn registered_effect(name: &str) -> Option<Effect> {
  matches!(
    name,
    "println" | "eprintln" | "echo" | "&try-call-dylib-edn" | "&try-call-dylib-edn-fn"
  )
  .then_some(Effect::Io)
}

/// Map Snapshot `:tags` on a core/host definition to normalized effect kinds.
/// Shared between `effects_graph` analysis and `typed_ir_opt` purity invariants.
pub fn tags_to_effect_kinds(tags: &HashSet<cirru_edn::EdnTag>) -> Vec<String> {
  let mut kinds = vec![];
  if tags.contains(&cirru_edn::EdnTag::new("log")) {
    kinds.push("console".into());
  }
  if tags.contains(&cirru_edn::EdnTag::new("file")) {
    kinds.push("io/file".into());
  }
  if tags.contains(&cirru_edn::EdnTag::new("env")) {
    kinds.push("env".into());
  }
  if tags.contains(&cirru_edn::EdnTag::new("control")) {
    kinds.push("control".into());
  }
  if tags.contains(&cirru_edn::EdnTag::new("interop")) {
    kinds.push("interop/host".into());
  }
  if tags.contains(&cirru_edn::EdnTag::new("async")) {
    kinds.push("async".into());
  }
  if tags.contains(&cirru_edn::EdnTag::new("watch")) {
    kinds.push("state/watch".into());
  }
  if tags.contains(&cirru_edn::EdnTag::new("io")) && kinds.is_empty() {
    kinds.push("io".into());
  }
  if tags.contains(&cirru_edn::EdnTag::new("effect")) {
    kinds.push("effect".into());
  }
  kinds.sort();
  kinds.dedup();
  kinds
}

/// Returns `true` when Snapshot `:tags` declare any observable effect kind.
pub fn has_effect_tag(tags: &HashSet<cirru_edn::EdnTag>) -> bool {
  !tags_to_effect_kinds(tags).is_empty()
}

pub(super) fn declared_effects(features: &HashSet<cirru_edn::EdnTag>) -> HashSet<Effect> {
  let mut effects = HashSet::new();
  for feature in features {
    match feature.ref_str() {
      STATE_FEATURE => {
        effects.insert(Effect::State);
      }
      IO_FEATURE => {
        effects.insert(Effect::Io);
      }
      _ => {}
    }
  }
  effects
}

pub(super) fn schema_effects(schema: &CalcitTypeAnnotation) -> HashSet<Effect> {
  schema
    .resolve_to_fn()
    .map(|signature| declared_effects(&signature.features))
    .unwrap_or_default()
}

/// Core functions whose callback is declared `Dynamic` but called before
/// they return; type checking narrows these slots to a callback with the
/// same pass-through treatment (`carry_callback_slot_features`).
pub(super) fn core_open_callback_slots(head: Option<&Calcit>) -> &'static [usize] {
  if matches!(head, Some(Calcit::Syntax(CalcitSyntax::Try, _))) {
    return &[1];
  }
  let name = match head {
    Some(Calcit::Import(import)) if import.ns.as_ref() == crate::calcit::CORE_NS => import.def.as_ref(),
    Some(Calcit::Proc(proc)) => proc.as_ref(),
    Some(Calcit::Fn { info, .. }) if info.def_ns.as_ref() == crate::calcit::CORE_NS => info.name.as_ref(),
    _ => return &[],
  };
  match name {
    "&list:sort-by" => &[1],
    _ => &[],
  }
}

/// Core callback slots that run the callback before returning: marked
/// `:pass`, or a bare `Fn` (`any?`, `filter`, `every?`, ...).
pub(super) fn is_pass_slot(slot: &CalcitTypeAnnotation) -> bool {
  matches!(slot, CalcitTypeAnnotation::DynFn)
    || slot.resolve_to_fn().is_some_and(|signature| {
      signature
        .features
        .iter()
        .any(|feature| feature.ref_str() == crate::calcit::PASS_EFFECTS_FEATURE)
    })
}

pub(super) fn is_ref_constructor(form: &Calcit) -> bool {
  matches!(form, Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::Ref))))
}

/// Trap-prone runtime procs disallowed when `:feature-policy (:trap :warn|:error)` is active.
pub(super) fn proc_trap_reason(proc: &CalcitProc) -> Option<&'static str> {
  use CalcitProc::*;
  match proc {
    Raise => Some("uses `raise` (untyped trap); return `Result<T, E>` or `Option<T>` instead"),
    Unreachable | NativeUnreachable => {
      Some("uses `unreachable!` (explicit trap); handle all cases explicitly or return `Result<T, E>`")
    }
    Quit => Some("uses `quit!` (abrupt process/instance termination); return `Result<T, E>` instead"),
    NativeListNth => Some("uses `&list:nth` (traps on out-of-bounds index); use `.get` returning `Option<T>` instead"),
    NativeEnumNth => Some("uses `&enum:nth` (traps on out-of-bounds payload index); use `match` instead"),
    _ => None,
  }
}

/// Trap-prone core helpers disallowed when `:feature-policy (:trap :warn|:error)` is active.
pub(super) fn import_trap_reason(import: &CalcitImport) -> Option<&'static str> {
  if import.ns.as_ref() != crate::calcit::CORE_NS {
    return None;
  }
  match import.def.as_ref() {
    "option:unwrap" => {
      Some("calls `option:unwrap` (traps on `None`); use `match`, `if-let`, `.unwrap-or`, or `.unwrap-or-else` instead")
    }
    "result:unwrap" => Some("calls `result:unwrap` (traps on `Err`); use `match`, `let?`, `.unwrap-or`, or `.unwrap-or-else` instead"),
    "&get-raw" => Some("calls `&get-raw` (traps on missing key or out-of-bounds index); use `.get` returning `Option<T>` instead"),
    _ => None,
  }
}

/// Trap-prone method calls disallowed when `:feature-policy (:trap :warn|:error)` is active.
pub(super) fn method_trap_reason(method: &str) -> Option<&'static str> {
  match method {
    "unwrap" => Some("calls `.unwrap` (traps on `None` / `Err`); use `match`, `let?`, `.unwrap-or`, or `.unwrap-or-else` instead"),
    _ => None,
  }
}

/// Blocking codes among this module's diagnostics.
pub(crate) fn is_blocking_code(code: &str) -> bool {
  matches!(
    code,
    STATE_FEATURE_ERROR | IO_FEATURE_ERROR | DBG_IN_ENTRY_ERROR | GLOBAL_STATE_ERROR | TRAP_POLICY_ERROR
  )
}
