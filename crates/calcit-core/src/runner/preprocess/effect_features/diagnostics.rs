//! Diagnostic and entry-policy advisory emission for effect checks.

use std::sync::Arc;

use crate::calcit::{LocatedWarning, NodeLocation};
use crate::program;
use crate::snapshot::FeaturePolicy;

use super::policies::{
  AMBIENT_IO_POLICY, AMBIENT_IO_POLICY_ERROR, AMBIENT_IO_POLICY_WARNING, DBG_IN_ENTRY_ERROR, DBG_IN_ENTRY_WARNING, DBG_POLICY, Effect,
  GLOBAL_STATE_ERROR, GLOBAL_STATE_POLICY, GLOBAL_STATE_WARNING, TRAP_POLICY, TRAP_POLICY_ERROR, TRAP_POLICY_WARNING,
};
use super::{Checker, Scope, ScopeTarget};

fn policy_label_and_code(policy: FeaturePolicy, warning_code: &'static str, error_code: &'static str) -> (&'static str, &'static str) {
  if policy == FeaturePolicy::Error {
    ("[Error]", error_code)
  } else {
    ("[Warn]", warning_code)
  }
}

pub(super) fn top_level_defref_advisory(ns: &str, def: &str, policy: FeaturePolicy) -> Option<LocatedWarning> {
  if policy == FeaturePolicy::Allow {
    return None;
  }
  let (label, code) = policy_label_and_code(policy, GLOBAL_STATE_WARNING, GLOBAL_STATE_ERROR);
  Some(LocatedWarning::new_with_detail(
    format!(
      "{label} {ns}/{def} declares top-level mutable state with `defref`, which the active entry's `:feature-policy` `:global-state` does not allow; externalize state to a host capability (such as key-value or database storage) for stateless scaling"
    ),
    NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![])),
    Some(code.to_owned()),
    None,
  ))
}

impl Checker<'_> {
  pub(super) fn fallback_location(&self) -> NodeLocation {
    NodeLocation::new(Arc::from(self.ns), Arc::from(self.def), Arc::new(vec![]))
  }

  fn emit_entry_policy_advisory(
    &mut self,
    policy: FeaturePolicy,
    warning_code: &'static str,
    error_code: &'static str,
    near: Option<&NodeLocation>,
    build_message: impl FnOnce(&'static str) -> String,
    detail: Option<&str>,
  ) {
    let (label, code) = policy_label_and_code(policy, warning_code, error_code);
    let location = near.cloned().unwrap_or_else(|| self.fallback_location());
    self.advisories.push(LocatedWarning::new_with_detail(
      build_message(label),
      location,
      Some(code.to_owned()),
      detail.map(str::to_owned),
    ));
  }

  pub(super) fn require(&mut self, scope: &Scope, effect: Effect, trigger: &str, near: Option<&NodeLocation>) {
    if effect == Effect::State {
      self.note_global_state(scope, trigger, near);
    }
    if self.only_entry_policies {
      return;
    }
    if !self.via_dependency
      && let Some(summary) = self.summary.as_mut()
    {
      match &scope.target {
        ScopeTarget::Top => match effect {
          Effect::State => summary.state = true,
          Effect::Io => summary.io = true,
        },
        ScopeTarget::LocalFnType(coord) => {
          let local = summary.local_fn_types.entry(coord.clone()).or_default();
          match effect {
            Effect::State => local.state = true,
            Effect::Io => local.io = true,
          }
        }
        ScopeTarget::UneditableLambda => {}
      }
    }
    if scope.declared.contains(&effect) || !self.reported.insert((scope.owner.clone(), effect)) {
      return;
    }
    let policy = effect.policy();
    if policy == FeaturePolicy::Allow {
      return;
    }
    let feature = effect.feature();
    let (warning, error) = effect.codes();
    let (label, code) = policy_label_and_code(policy, warning, error);
    let alternative = match effect {
      Effect::State => "pass the value in as an argument",
      Effect::Io => "use `dbg` for temporary debug output",
    };
    let message = match &scope.target {
      ScopeTarget::Top => format!(
        "{label} {} {trigger} but its Fn schema does not declare `:{feature}`; {alternative}, or add the feature: calcit edit schema '{}/{}' --add-feature {feature}",
        scope.owner, self.ns, self.def
      ),
      ScopeTarget::LocalFnType(_) | ScopeTarget::UneditableLambda => format!(
        "{label} {} {trigger} but its local `fn-type` does not declare `:{feature}`; {alternative}, or add `:{feature}` to its `fn-type` `(:features ...)`",
        scope.owner
      ),
    };
    let hint = match &scope.target {
      ScopeTarget::Top => format!(
        "add `(:features :{feature})` to `{}/{}` schema (or run `calcit fix --rule effect-features-v1`); `:state` / `:io` propagate to callers; set `:feature-policy` `:{feature}` on the entry to control this check",
        self.ns, self.def
      ),
      ScopeTarget::LocalFnType(_) | ScopeTarget::UneditableLambda => format!(
        "add `(:features :{feature})` to the local `fn-type` (or run `calcit fix --rule effect-features-v1`); `:state` / `:io` propagate to callers; set `:feature-policy` `:{feature}` on the entry to control this check"
      ),
    };
    let location = near.cloned().unwrap_or_else(|| self.fallback_location());
    self.advisories.push(LocatedWarning::new_with_detail(
      message,
      location,
      Some(code.to_owned()),
      Some(hint),
    ));
  }

  pub(super) fn note_global_state(&mut self, scope: &Scope, trigger: &str, near: Option<&NodeLocation>) {
    let policy = program::configured_feature_policy(GLOBAL_STATE_POLICY).unwrap_or(FeaturePolicy::Allow);
    if policy == FeaturePolicy::Allow || self.global_state_reported {
      return;
    }
    self.global_state_reported = true;
    self.emit_entry_policy_advisory(
      policy,
      GLOBAL_STATE_WARNING,
      GLOBAL_STATE_ERROR,
      near,
      |label| {
        format!(
          "{label} {} {trigger}, which the active entry's `:feature-policy` `:global-state` does not allow; pass state explicitly or externalize it to a host capability for stateless scaling",
          scope.owner
        )
      },
      None,
    );
  }

  pub(super) fn note_trap(&mut self, scope: &Scope, trigger: &str, near: Option<&NodeLocation>) {
    let policy = program::configured_feature_policy(TRAP_POLICY).unwrap_or(FeaturePolicy::Allow);
    if policy == FeaturePolicy::Allow || self.trap_reported {
      return;
    }
    self.trap_reported = true;
    self.emit_entry_policy_advisory(
      policy,
      TRAP_POLICY_WARNING,
      TRAP_POLICY_ERROR,
      near,
      |label| {
        format!(
          "{label} {} {trigger}, which the active entry's `:feature-policy` `:trap` does not allow",
          scope.owner
        )
      },
      Some(
        "WASM traps abort the component instance without structured errors; prefer total functions returning `Result<T, E>` or `Option<T>` (`match` / `let?` / `.unwrap-or`)",
      ),
    );
  }

  pub(super) fn note_ambient_io(&mut self, scope: &Scope, trigger: &str, near: Option<&NodeLocation>) {
    let policy = program::configured_feature_policy(AMBIENT_IO_POLICY).unwrap_or(FeaturePolicy::Allow);
    if policy == FeaturePolicy::Allow || self.ambient_io_reported {
      return;
    }
    self.ambient_io_reported = true;
    self.emit_entry_policy_advisory(
      policy,
      AMBIENT_IO_POLICY_WARNING,
      AMBIENT_IO_POLICY_ERROR,
      near,
      |label| {
        format!(
          "{label} {} {trigger}, which the active entry's `:feature-policy` `:ambient-io` does not allow",
          scope.owner
        )
      },
      Some(
        "cloud-native WASI components use explicit capability injection (`defwasm-import` for `wasi:logging`, `wasi:config`, `wasi:keyvalue`, `wasi:clocks`, etc.) instead of ambient `calcit.core` host IO primitives",
      ),
    );
  }

  pub(super) fn note_dbg(&mut self, near: Option<&NodeLocation>) {
    if self.only_entry_policies {
      return;
    }
    let policy = program::configured_feature_policy(DBG_POLICY).unwrap_or(FeaturePolicy::Allow);
    if policy == FeaturePolicy::Allow || self.dbg_reported {
      return;
    }
    self.dbg_reported = true;
    let ns = self.ns;
    let def = self.def;
    self.emit_entry_policy_advisory(
      policy,
      DBG_IN_ENTRY_WARNING,
      DBG_IN_ENTRY_ERROR,
      near,
      |label| {
        format!(
          "{label} {ns}/{def} uses `dbg`, which the active entry's `:feature-policy` `:dbg` does not allow; remove the debug output before release"
        )
      },
      None,
    );
  }
}
