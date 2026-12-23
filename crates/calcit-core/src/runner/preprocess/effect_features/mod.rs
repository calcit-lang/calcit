//! Effect boundaries for `:state` and `:io` (#2710).
//!
//! A function that reads or writes a Ref it did not create, prints, touches
//! files, the environment, the clock or the process has to declare the matching
//! feature in its `Fn` schema. The rule is "occurrence is use": a primitive
//! operation, a call to or a reference of a definition that declares the
//! feature, or a call of a local `Fn` value whose type carries it, all count
//! for the enclosing definition. A nested lambda without its own `hint-fn`
//! features belongs to the enclosing definition; a lambda that declares
//! `:state` / `:io` itself is checked against its own declaration instead, and
//! creating it is not a use.
//!
//! Unlike `:js-ffi`, which is lexical, these features propagate to callers:
//! they describe behaviour a caller can observe.
//!
//! Core functions are read from their source (`read-file` is an alias of the
//! `&read-file` proc, `deref` wraps `&atom:deref`), so their frozen schemas do
//! not need to list features.
//!
//! `dbg` expands to `calcit.core/&dbg-print`, which is not an effect; the entry
//! policy `:dbg` decides whether such debug output is allowed. `eprintln` in a
//! block that ends by raising is failure reporting (assertion macros expand to
//! this shape), not an effect.
//!
//! The check runs on the preprocessed definition, so macro expansions are
//! already resolved to `Proc`, `Syntax`, `Registered` and `Import` heads.

mod callbacks;
mod calls;
mod core_scan;
mod diagnostics;
mod policies;
mod walker;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::calcit::{Calcit, CalcitSyntax, LocatedWarning};
use crate::program;
use crate::snapshot::FeaturePolicy;

#[cfg(test)]
pub(crate) use policies::proc_effect;
pub(crate) use policies::{AMBIENT_IO_POLICY, DBG_POLICY, Effect, GLOBAL_STATE_POLICY, TRAP_POLICY, is_blocking_code};
pub use policies::{
  AMBIENT_IO_POLICY_ERROR, AMBIENT_IO_POLICY_WARNING, DBG_IN_ENTRY_ERROR, DBG_IN_ENTRY_WARNING, GLOBAL_STATE_ERROR,
  GLOBAL_STATE_WARNING, IO_FEATURE_ERROR, IO_FEATURE_WARNING, STATE_FEATURE_ERROR, STATE_FEATURE_WARNING, TRAP_POLICY_ERROR,
  TRAP_POLICY_WARNING, has_effect_tag, tags_to_effect_kinds,
};

use policies::declared_effects;

/// Which editable (or non-editable) effect scope is currently being checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ScopeTarget {
  /// The top-level definition's own schema scope.
  Top,
  /// A nested lambda with an explicit source-written `fn-type` at `coord` in `self.ns/self.def`.
  LocalFnType(Vec<u16>),
  /// A nested lambda with its own effect scope whose `fn-type` is not an editable source node.
  UneditableLambda,
}

/// One function scope whose declared features are checked.
struct Scope {
  owner: String,
  declared: HashSet<Effect>,
  target: ScopeTarget,
}

type BoundCallbackEffects = HashMap<(Arc<str>, u16), Vec<(Effect, String)>>;
type BoundCallbackCoords = HashMap<(Arc<str>, u16), Vec<Vec<u16>>>;

/// Snapshot of lexical tracking state restored when leaving a scoped form
/// (`CoreLet`, `Match`, or nested `Defn`).
struct LexicalSnapshot {
  local_refs: HashSet<(Arc<str>, u16)>,
  local_open_callback_slots: HashMap<(Arc<str>, u16), &'static [usize]>,
  local_callback_effects: BoundCallbackEffects,
  local_callback_coords: BoundCallbackCoords,
  scope_types: super::ScopeTypes,
}

/// What a local `fn-type` lambda inside a definition needs, before solving
/// to a fixpoint in `calcit fix --rule effect-features-v1`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalFnTypeEffectSummary {
  pub state: bool,
  pub io: bool,
  pub declared_state: bool,
  pub declared_io: bool,
  pub deps: BTreeSet<(Arc<str>, Arc<str>)>,
  pub local_deps: BTreeSet<Vec<u16>>,
  /// When passed directly into a typed non-`:pass` callback slot (call argument or struct field),
  /// whether that slot accepts `:state` / `:io`. `None` means no direct non-`:pass` restriction.
  pub slot_allows_state: Option<bool>,
  pub slot_allows_io: Option<bool>,
}

/// What a definition's own scope needs, before its schema is consulted:
/// effects it causes itself, and the project definitions it uses whose
/// features it inherits. `calcit fix --rule effect-features-v1` solves these
/// to a fixpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectSummary {
  pub state: bool,
  pub io: bool,
  pub deps: BTreeSet<(Arc<str>, Arc<str>)>,
  pub local_fn_types: BTreeMap<Vec<u16>, LocalFnTypeEffectSummary>,
  pub local_deps: BTreeSet<Vec<u16>>,
}

/// Summaries keyed by `(namespace, definition)`.
pub type EffectSummaries = HashMap<(Arc<str>, Arc<str>), EffectSummary>;

static RECORDING: Mutex<Option<EffectSummaries>> = Mutex::new(None);

/// Start collecting [`EffectSummary`] values for every checked definition.
pub fn start_effect_summaries() {
  *RECORDING.lock().expect("effect summaries") = Some(HashMap::new());
}

/// Stop collecting and return the summaries gathered since the last start.
pub fn take_effect_summaries() -> EffectSummaries {
  RECORDING.lock().expect("effect summaries").take().unwrap_or_default()
}

fn recording() -> bool {
  RECORDING.lock().expect("effect summaries").is_some()
}

struct Checker<'a> {
  ns: &'a str,
  def: &'a str,
  /// Locals bound to a Ref created by `ref` inside this definition.
  local_refs: HashSet<(Arc<str>, u16)>,
  /// Locals bound to core functions with open `:pass`-like callback slots.
  local_open_callback_slots: HashMap<(Arc<str>, u16), &'static [usize]>,
  /// Effects carried by `let`- or `set!`-bound local callback values.
  local_callback_effects: BoundCallbackEffects,
  /// Source `fn-type` coordinates of `let`- or `set!`-bound local callback values.
  local_callback_coords: BoundCallbackCoords,
  /// Non-`:pass` callback slot effect permissions `(allows_state, allows_io)` keyed by local `fn-type` coord.
  slot_constraints: HashMap<Vec<u16>, (bool, bool)>,
  /// Static types active in the current lexical scope for method/trait lookup.
  scope_types: super::ScopeTypes,
  /// `(owner, effect)` pairs already reported, one diagnostic each.
  reported: HashSet<(String, Effect)>,
  dbg_reported: bool,
  global_state_reported: bool,
  trap_reported: bool,
  ambient_io_reported: bool,
  /// When checking `defwasm-export` or untyped helpers, enforce entry policies
  /// (`:global-state` / `:trap` / `:ambient-io`) without changing existing
  /// `:state`/`:io` schema-declaration checks.
  only_entry_policies: bool,
  /// Inside a block that ends with `raise`, where `eprintln` reports the failure.
  failure_report: bool,
  advisories: Vec<LocatedWarning>,
  /// Collected for `calcit fix` when recording is on.
  summary: Option<EffectSummary>,
  /// Set while reporting a project definition's features: that need comes
  /// from a dependency, not from this definition's own body.
  via_dependency: bool,
}

impl<'a> Checker<'a> {
  fn new(ns: &'a str, def: &'a str, scope_types: super::ScopeTypes, only_entry_policies: bool, record: bool) -> Self {
    Self {
      ns,
      def,
      local_refs: HashSet::new(),
      local_open_callback_slots: HashMap::new(),
      local_callback_effects: HashMap::new(),
      local_callback_coords: HashMap::new(),
      slot_constraints: HashMap::new(),
      scope_types,
      reported: HashSet::new(),
      dbg_reported: false,
      global_state_reported: false,
      trap_reported: false,
      ambient_io_reported: false,
      only_entry_policies,
      failure_report: false,
      advisories: vec![],
      summary: (!only_entry_policies && record).then(EffectSummary::default),
      via_dependency: false,
    }
  }

  fn snapshot_lexical_state(&self) -> LexicalSnapshot {
    LexicalSnapshot {
      local_refs: self.local_refs.clone(),
      local_open_callback_slots: self.local_open_callback_slots.clone(),
      local_callback_effects: self.local_callback_effects.clone(),
      local_callback_coords: self.local_callback_coords.clone(),
      scope_types: self.scope_types.clone(),
    }
  }

  fn restore_lexical_state(&mut self, snapshot: LexicalSnapshot) {
    self.local_refs = snapshot.local_refs;
    self.local_open_callback_slots = snapshot.local_open_callback_slots;
    self.local_callback_effects = snapshot.local_callback_effects;
    self.local_callback_coords = snapshot.local_callback_coords;
    self.scope_types = snapshot.scope_types;
  }

  fn reset_lexical_state_from(&mut self, snapshot: &LexicalSnapshot) {
    self.local_refs.clone_from(&snapshot.local_refs);
    self.local_open_callback_slots.clone_from(&snapshot.local_open_callback_slots);
    self.local_callback_effects.clone_from(&snapshot.local_callback_effects);
    self.local_callback_coords.clone_from(&snapshot.local_callback_coords);
    self.scope_types.clone_from(&snapshot.scope_types);
  }
}

/// Check one preprocessed top-level definition for effect declarations, `:dbg`,
/// `:global-state`, `:trap`, and `:ambient-io` policies.
pub(crate) fn check_definition(ns: &str, def: &str, resolved: &Calcit) -> Vec<LocatedWarning> {
  let global_state_policy = program::configured_feature_policy(GLOBAL_STATE_POLICY).unwrap_or(FeaturePolicy::Allow);
  let trap_policy = program::configured_feature_policy(TRAP_POLICY).unwrap_or(FeaturePolicy::Allow);
  let ambient_io_policy = program::configured_feature_policy(AMBIENT_IO_POLICY).unwrap_or(FeaturePolicy::Allow);
  let has_entry_policy =
    global_state_policy != FeaturePolicy::Allow || trap_policy != FeaturePolicy::Allow || ambient_io_policy != FeaturePolicy::Allow;
  let is_top_level_defref = matches!(resolved, Calcit::Ref(..))
    || matches!(resolved, Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defref, _))));
  if is_top_level_defref {
    return diagnostics::top_level_defref_advisory(ns, def, global_state_policy)
      .into_iter()
      .collect();
  }

  let Calcit::List(items) = resolved else {
    return vec![];
  };
  let is_wasm_export = matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::DefWasmExport, _)));
  let is_defn = matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)));
  if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defmacro, _))) {
    return vec![];
  }
  if !is_defn && !is_wasm_export {
    if !has_entry_policy {
      return vec![];
    }
    let mut checker = Checker::new(ns, def, super::ScopeTypes::new(), true, false);
    let scope = Scope {
      owner: format!("{ns}/{def}"),
      declared: HashSet::new(),
      target: ScopeTarget::Top,
    };
    checker.walk(resolved, &scope, None);
    return checker.advisories;
  }
  let state_policy = Effect::State.policy();
  let io_policy = Effect::Io.policy();
  let dbg_policy = program::configured_feature_policy(DBG_POLICY).unwrap_or(FeaturePolicy::Allow);
  let record = recording();
  if is_wasm_export {
    if !has_entry_policy {
      return vec![];
    }
  } else if !record
    && state_policy == FeaturePolicy::Allow
    && io_policy == FeaturePolicy::Allow
    && dbg_policy == FeaturePolicy::Allow
    && !has_entry_policy
  {
    return vec![];
  }
  // Only a structured `Fn` schema can declare `:state` / `:io` features;
  // untyped helpers still participate in `:global-state` and `:trap` enforcement when enabled.
  let schema = super::resolve_namespace_type_refs_for_body(program::lookup_def_schema(ns, def), ns);
  let signature = schema.resolve_to_fn();
  if signature.is_none() && !has_entry_policy {
    return vec![];
  }
  let only_entry_policies = is_wasm_export || signature.is_none();
  let mut scope_types = super::ScopeTypes::new();
  if let Some(sig) = signature.as_ref() {
    scope_types.bind_function_generics(sig.as_ref(), ns);
  }
  if let Some(Calcit::List(params)) = items.get(2) {
    for param in params.iter() {
      if let Calcit::Local(local) = param {
        scope_types.bind_parameter(local.sym.clone(), local.type_info.clone());
      }
    }
  }
  let mut checker = Checker::new(ns, def, scope_types, only_entry_policies, record);
  let scope = Scope {
    owner: format!("{ns}/{def}"),
    declared: signature.as_ref().map(|sig| declared_effects(&sig.features)).unwrap_or_default(),
    target: ScopeTarget::Top,
  };
  for item in items.iter().skip(3) {
    checker.walk(item, &scope, None);
  }
  if let Some(summary) = checker.summary.take()
    && let Some(store) = RECORDING.lock().expect("effect summaries").as_mut()
  {
    store.insert((Arc::from(ns), Arc::from(def)), summary);
  }
  checker.advisories
}
