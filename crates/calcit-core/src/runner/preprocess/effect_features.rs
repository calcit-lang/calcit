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

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use crate::calcit::{
  Calcit, CalcitCallKind, CalcitFnTypeAnnotation, CalcitImport, CalcitLocal, CalcitProc, CalcitSyntax, CalcitTrait,
  CalcitTypeAnnotation, LocatedWarning, MethodKind, NodeLocation,
};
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
pub const TRAP_POLICY_ERROR: &str = super::static_core::STATIC_CORE_BOUNDARY_ERROR;
pub const AMBIENT_IO_POLICY_WARNING: &str = "W_PREPROCESS";
pub const AMBIENT_IO_POLICY_ERROR: &str = super::static_core::STATIC_CORE_BOUNDARY_ERROR;

const DBG_PRINT_DEF: &str = "&dbg-print";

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
  fn feature(self) -> &'static str {
    match self {
      Self::State => STATE_FEATURE,
      Self::Io => IO_FEATURE,
    }
  }

  fn codes(self) -> (&'static str, &'static str) {
    match self {
      Self::State => (STATE_FEATURE_WARNING, STATE_FEATURE_ERROR),
      Self::Io => (IO_FEATURE_WARNING, IO_FEATURE_ERROR),
    }
  }

  fn policy(self) -> FeaturePolicy {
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
    | ReadFile
    | NativeFsReadBytes
    | NativeFsReadText
    | NativeReadStdinText
    | NativeFsReadDir
    | ReadDir
    | WriteFile
    | NativeFsWriteBytes
    | NativeFsWriteText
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

fn declared_effects(features: &HashSet<cirru_edn::EdnTag>) -> HashSet<Effect> {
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

fn resolve_fn_in_ns(ns: &str, schema: &Arc<CalcitTypeAnnotation>) -> Option<Arc<CalcitFnTypeAnnotation>> {
  schema
    .resolve_to_fn()
    .or_else(|| super::resolve_namespace_type_refs_for_body(schema.clone(), ns).resolve_to_fn())
}

fn lookup_non_core_import_schema(ns: &str, def: &str) -> Arc<CalcitTypeAnnotation> {
  let source_schema = program::lookup_def_schema(ns, def);
  let schema = if !matches!(source_schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    source_schema
  } else {
    program::lookup_compiled_def(ns, def)
      .map(|compiled| compiled.schema)
      .unwrap_or(source_schema)
  };
  super::resolve_namespace_type_refs_for_body(schema, ns)
}

fn schema_effects(schema: &CalcitTypeAnnotation) -> HashSet<Effect> {
  schema
    .resolve_to_fn()
    .map(|signature| declared_effects(&signature.features))
    .unwrap_or_default()
}

/// One function scope whose declared features are checked.
struct Scope {
  owner: String,
  declared: HashSet<Effect>,
  /// The definition's own scope, as opposed to a lambda with its own hint.
  top: bool,
}

type BoundCallbackEffects = HashMap<(Arc<str>, u16), Vec<(Effect, String)>>;

/// What a definition's own scope needs, before its schema is consulted:
/// effects it causes itself, and the project definitions it uses whose
/// features it inherits. `calcit fix --rule effect-features-v1` solves these
/// to a fixpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectSummary {
  pub state: bool,
  pub io: bool,
  pub deps: BTreeSet<(Arc<str>, Arc<str>)>,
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
    if global_state_policy == FeaturePolicy::Allow {
      return vec![];
    }
    let (label, code) = if global_state_policy == FeaturePolicy::Error {
      ("[Error]", GLOBAL_STATE_ERROR)
    } else {
      ("[Warn]", GLOBAL_STATE_WARNING)
    };
    return vec![LocatedWarning::new_with_detail(
      format!(
        "{label} {ns}/{def} declares top-level mutable state with `defref`, which the active entry's `:feature-policy` `:global-state` does not allow; externalize state to a host capability (such as key-value or database storage) for stateless scaling"
      ),
      NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![])),
      Some(code.to_owned()),
      None,
    )];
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
    let mut checker = Checker {
      ns,
      def,
      local_refs: HashSet::new(),
      local_open_callback_slots: HashMap::new(),
      local_callback_effects: HashMap::new(),
      scope_types: super::ScopeTypes::new(),
      reported: HashSet::new(),
      dbg_reported: false,
      global_state_reported: false,
      trap_reported: false,
      ambient_io_reported: false,
      only_entry_policies: true,
      failure_report: false,
      advisories: vec![],
      summary: None,
      via_dependency: false,
    };
    let scope = Scope {
      owner: format!("{ns}/{def}"),
      declared: HashSet::new(),
      top: true,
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
  let mut checker = Checker {
    ns,
    def,
    local_refs: HashSet::new(),
    local_open_callback_slots: HashMap::new(),
    local_callback_effects: HashMap::new(),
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
  };
  let scope = Scope {
    owner: format!("{ns}/{def}"),
    declared: signature.as_ref().map(|sig| declared_effects(&sig.features)).unwrap_or_default(),
    top: true,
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

impl Checker<'_> {
  fn fallback_location(&self) -> NodeLocation {
    NodeLocation::new(Arc::from(self.ns), Arc::from(self.def), Arc::new(vec![]))
  }

  fn walk(&mut self, form: &Calcit, scope: &Scope, near: Option<&NodeLocation>) {
    match form {
      Calcit::Proc(proc) => {
        if let Some(reason) = proc_trap_reason(proc) {
          self.note_trap(scope, reason, near);
        }
        if let Some(effect) = proc_effect(proc) {
          let trigger = format!("uses `{proc}`");
          if effect == Effect::Io {
            self.note_ambient_io(scope, &trigger, near);
          }
          self.require(scope, effect, &trigger, near);
        }
      }
      Calcit::Registered(name) => {
        if self.failure_report && name.as_ref() == "eprintln" {
          return;
        }
        if let Some(effect) = registered_effect(name) {
          let trigger = format!("uses `{name}`");
          if effect == Effect::Io {
            self.note_ambient_io(scope, &trigger, near);
          }
          self.require(scope, effect, &trigger, near);
        }
      }
      Calcit::Import(import) => {
        if import.ns.as_ref() == crate::calcit::CORE_NS && import.def.as_ref() == DBG_PRINT_DEF {
          self.note_dbg(near);
          return;
        }
        if let Some(reason) = import_trap_reason(import) {
          self.note_trap(scope, reason, near);
        }
        self.charge_import_effects(import, scope, near);
      }
      Calcit::Method(method_name, MethodKind::Invoke(_) | MethodKind::InvokeNative) => {
        if let Some(reason) = method_trap_reason(method_name.as_ref()) {
          self.note_trap(scope, reason, near);
        }
      }
      Calcit::List(items) => self.walk_list(items, scope, near),
      _ => {}
    }
  }

  fn walk_list(&mut self, items: &crate::calcit::CalcitList, scope: &Scope, near: Option<&NodeLocation>) {
    let located = items
      .iter()
      .find_map(Calcit::get_location)
      .filter(|location| !location.coord.is_empty());
    let near = located.as_ref().or(near);
    match items.first() {
      // Type annotations and quoted code are data, not behaviour.
      Some(Calcit::Syntax(CalcitSyntax::HintFn | CalcitSyntax::Quote, _)) => {}
      Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => self.walk_lambda(items, scope, near),
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
        // Local Ref, HOF-alias, callback-effect, and type bindings only belong
        // inside their own lexical body; restore the outer state on exit so
        // inner defs do not leak into outer same-named locals while retaining
        // `set!` updates to outer unshadowed bindings.
        let saved_refs = self.local_refs.clone();
        let saved_slots = self.local_open_callback_slots.clone();
        let mut saved_callbacks = self.local_callback_effects.clone();
        let saved_types = self.scope_types.clone();
        let mut shadowed_sym: Option<Arc<str>> = None;
        if let Some(Calcit::List(binding)) = items.get(1)
          && let (Some(Calcit::Local(local)), Some(init)) = (binding.first(), binding.get(1))
        {
          self.walk(init, scope, near);
          // Read open-slot, local-ref, and callback provenance before `shadow` clears same-named outer bindings.
          let init_slots = self.open_callback_slots_for_expr(init);
          let init_is_local_ref =
            is_ref_constructor(init) || matches!(init, Calcit::Local(src) if self.local_refs.contains(&(src.sym.clone(), src.idx)));
          let mut init_callback_effects = Vec::new();
          self.collect_callback_effects(init, &self.local_callback_effects, &self.scope_types, &mut init_callback_effects);
          self.shadow(&local.sym);
          if init_is_local_ref {
            self.local_refs.insert((local.sym.clone(), local.idx));
          }
          if let Some(slots) = init_slots {
            self.local_open_callback_slots.insert((local.sym.clone(), local.idx), slots);
          }
          if !init_callback_effects.is_empty() {
            self
              .local_callback_effects
              .insert((local.sym.clone(), local.idx), init_callback_effects);
          }
          let init_type = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
            local.type_info.clone()
          } else {
            super::type_inference::resolve_type_value(init, &self.scope_types).unwrap_or_else(|| local.type_info.clone())
          };
          self.scope_types.insert(local.sym.clone(), init_type);
          shadowed_sym = Some(local.sym.clone());
        }
        let body = items.iter().skip(2).collect::<Vec<_>>();
        let ends_with_raise = matches!(body.last(), Some(Calcit::List(last)) if matches!(last.first(), Some(Calcit::Proc(CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable))));
        let previous = self.failure_report;
        if ends_with_raise {
          self.failure_report = true;
        }
        for item in body {
          self.walk(item, scope, near);
        }
        self.failure_report = previous;
        merge_outer_callback_effects(&mut saved_callbacks, &self.local_callback_effects, |sym| {
          shadowed_sym.as_ref() == Some(sym)
        });
        self.local_refs = saved_refs;
        self.local_open_callback_slots = saved_slots;
        self.local_callback_effects = saved_callbacks;
        self.scope_types = saved_types;
      }
      Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
        if let Some(scrutinee) = items.get(1) {
          self.walk(scrutinee, scope, near);
        }
        if let Some(branches) = super::type_inference::preprocessed_match_branches(items) {
          let base_refs = self.local_refs.clone();
          let base_slots = self.local_open_callback_slots.clone();
          let base_callbacks = self.local_callback_effects.clone();
          let base_types = self.scope_types.clone();
          let mut merged_callbacks = base_callbacks.clone();
          for (pattern, body) in branches {
            self.local_refs.clone_from(&base_refs);
            self.local_open_callback_slots.clone_from(&base_slots);
            self.local_callback_effects.clone_from(&base_callbacks);
            self.scope_types.clone_from(&base_types);
            let mut pattern_shadowed = HashSet::new();
            collect_pattern_bound_names(pattern, &mut pattern_shadowed);
            self.bind_match_pattern_locals(pattern);
            self.walk(body, scope, near);
            merge_outer_callback_effects(&mut merged_callbacks, &self.local_callback_effects, |sym| {
              pattern_shadowed.contains(sym)
            });
          }
          self.local_refs = base_refs;
          self.local_open_callback_slots = base_slots;
          self.local_callback_effects = merged_callbacks;
          self.scope_types = base_types;
        } else {
          for item in items.iter().skip(2) {
            self.walk(item, scope, near);
          }
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::Reset, _)) => {
        self.check_ref_target(items.get(1), "reset!", scope, near);
        for item in items.iter().skip(2) {
          self.walk(item, scope, near);
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::CallSpread, _)) => {
        if let Some(callee) = items.get(1) {
          let call_args: Vec<&Calcit> = items
            .iter()
            .skip(2)
            .take_while(|arg| !matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
            .collect();
          self.charge_call_effects(Some(callee), &call_args, true, scope, near);
        }
        for item in items.iter().skip(1) {
          self.walk(item, scope, near);
        }
      }
      Some(Calcit::Proc(proc @ CalcitProc::AtomDeref)) => {
        let label = proc.to_string();
        self.check_ref_target(items.get(1), &label, scope, near);
        for item in items.iter().skip(2) {
          self.walk(item, scope, near);
        }
      }
      Some(Calcit::Import(import)) if import.ns.as_ref() == crate::calcit::CORE_NS && import.def.as_ref() == "deref" => {
        self.check_ref_target(items.get(1), "deref", scope, near);
        for item in items.iter().skip(2) {
          self.walk(item, scope, near);
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeTraitCall)) => {
        let trait_args: Vec<&Calcit> = items.iter().skip(1).collect();
        self.charge_trait_call_effects(&trait_args, scope, near);
        for item in items.iter().skip(1) {
          self.walk(item, scope, near);
        }
      }
      Some(Calcit::Method(method_name, MethodKind::Invoke(receiver_hint))) => {
        if let Some(reason) = method_trap_reason(method_name.as_ref()) {
          self.note_trap(scope, reason, near);
        }
        let call_args: Vec<&Calcit> = items.iter().skip(1).collect();
        let handled_receiver = self.charge_method_call_effects(method_name.as_ref(), receiver_hint, &call_args, scope, near);
        let skip_count = if handled_receiver { 2 } else { 1 };
        for item in items.iter().skip(skip_count) {
          self.walk(item, scope, near);
        }
      }
      Some(head) if super::is_local_assignment(head) && matches!(items.get(1), Some(Calcit::Local(_))) => {
        if let (Some(Calcit::Local(target)), Some(rhs)) = (items.get(1), items.get(2)) {
          let mut rhs_effects = Vec::new();
          self.collect_callback_effects(rhs, &self.local_callback_effects, &self.scope_types, &mut rhs_effects);
          if !rhs_effects.is_empty() {
            let entry = self.local_callback_effects.entry((target.sym.clone(), target.idx)).or_default();
            for effect_entry in rhs_effects {
              if !entry.contains(&effect_entry) {
                entry.push(effect_entry);
              }
            }
          }
        }
        for item in items.iter().skip(1) {
          self.walk(item, scope, near);
        }
      }
      Some(Calcit::Local(_)) => {
        let call_args: Vec<&Calcit> = items.iter().skip(1).collect();
        self.charge_call_effects(items.first(), &call_args, false, scope, near);
        for item in items.iter().skip(1) {
          self.walk(item, scope, near);
        }
      }
      head => {
        let call_args: Vec<&Calcit> = items.iter().skip(1).collect();
        self.charge_call_effects(head, &call_args, false, scope, near);
        for item in items.iter() {
          self.walk(item, scope, near);
        }
      }
    }
  }

  fn open_callback_slots_for_expr(&self, expr: &Calcit) -> Option<&'static [usize]> {
    match expr {
      Calcit::Local(local) => self.local_open_callback_slots.get(&(local.sym.clone(), local.idx)).copied(),
      other => {
        let slots = core_open_callback_slots(Some(other));
        (!slots.is_empty()).then_some(slots)
      }
    }
  }

  fn charge_call_effects(
    &mut self,
    head: Option<&Calcit>,
    args: &[&Calcit],
    from_spread: bool,
    scope: &Scope,
    near: Option<&NodeLocation>,
  ) {
    match head {
      Some(Calcit::Local(local)) => {
        self.check_local_call(local, scope, near);
      }
      // Calling an inline lambda uses the effects its own hint declares;
      // building one without calling it does not.
      Some(Calcit::List(callee)) if matches!(callee.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
        for effect in lambda_declared_effects(callee) {
          self.require(
            scope,
            effect,
            &format!("calls an inline lambda that declares `:{}`", effect.feature()),
            near,
          );
        }
      }
      Some(Calcit::Proc(CalcitProc::NativeTraitCall)) if from_spread => {
        self.charge_trait_call_effects(args, scope, near);
        return;
      }
      Some(Calcit::Method(method_name, MethodKind::Invoke(receiver_hint))) if from_spread => {
        self.charge_method_call_effects(method_name.as_ref(), receiver_hint, args, scope, near);
        return;
      }
      Some(callee_expr @ Calcit::List(_)) => {
        let mut collected = Vec::new();
        self.collect_callback_effects(callee_expr, &self.local_callback_effects, &self.scope_types, &mut collected);
        for (effect, label) in collected {
          self.require(scope, effect, &format!("calls {label} that declares `:{}`", effect.feature()), near);
        }
      }
      _ => {}
    }
    self.charge_pass_slot_callbacks(head, args, scope, near);
  }

  /// A callback slot marked `:pass` (core `map`, `each`, `foldl`, …) calls
  /// the callback before the call returns, so the effects of a callback that
  /// declares them belong to this caller (#2726). Named definitions are
  /// already charged where they are referenced; this covers inline lambdas
  /// with their own hint and local `Fn` values whose type carries features.
  fn charge_pass_slot_callbacks(&mut self, head: Option<&Calcit>, args: &[&Calcit], scope: &Scope, near: Option<&NodeLocation>) {
    let (outer_sig, selected_case) = self.select_call_signature(head, args);
    self.charge_selected_case_effects(head, outer_sig.as_deref(), selected_case.as_deref(), scope, near);
    let open_callback_slots = head.and_then(|expr| self.open_callback_slots_for_expr(expr)).unwrap_or(&[]);
    let effective_sig = selected_case.as_deref().or(outer_sig.as_deref());
    self.charge_pass_signature_callbacks(effective_sig, open_callback_slots, args, scope, near);
  }

  fn callee_ns<'b>(&'b self, head: Option<&'b Calcit>) -> &'b str {
    match head {
      Some(Calcit::Import(import)) => import.ns.as_ref(),
      Some(Calcit::Fn { info, .. }) => info.def_ns.as_ref(),
      Some(Calcit::Proc(_)) => crate::calcit::CORE_NS,
      _ => self.ns,
    }
  }

  fn select_call_signature(
    &self,
    head: Option<&Calcit>,
    args: &[&Calcit],
  ) -> (Option<Arc<CalcitFnTypeAnnotation>>, Option<Arc<CalcitFnTypeAnnotation>>) {
    let Some(signature) = self.callee_signature(head) else {
      return (None, None);
    };
    if signature.cases.is_empty() {
      return (Some(signature), None);
    }
    let args_list = crate::calcit::CalcitList::Vector(args.iter().copied().cloned().collect());
    let callee_ns = self.callee_ns(head);
    let selected = super::checked_call_contract::select_fn_case(&signature, callee_ns, &args_list, &self.scope_types);
    (Some(signature), selected)
  }

  /// Charge effects declared on a selected `:cases` overload that are not
  /// already present on the outer fallback signature. These are call-site
  /// effects rather than outer-schema dependencies (`fix` cannot add `:io`/`:state`
  /// to a polymorphic outer schema without breaking pure cases).
  fn charge_selected_case_effects(
    &mut self,
    head: Option<&Calcit>,
    outer_sig: Option<&CalcitFnTypeAnnotation>,
    selected_case: Option<&CalcitFnTypeAnnotation>,
    scope: &Scope,
    near: Option<&NodeLocation>,
  ) {
    let Some(case_sig) = selected_case else {
      return;
    };
    let case_effects = declared_effects(&case_sig.features);
    if case_effects.is_empty() {
      return;
    }
    let outer_effects = outer_sig.map(|sig| declared_effects(&sig.features)).unwrap_or_default();
    let extra_case_effects: HashSet<Effect> = case_effects.difference(&outer_effects).copied().collect();
    if extra_case_effects.is_empty() {
      return;
    }
    let callee_desc = match head {
      Some(Calcit::Import(import)) => format!("{}/{}", import.ns, import.def),
      Some(Calcit::Fn { info, .. }) => format!("{}/{}", info.def_ns, info.name),
      Some(Calcit::Local(local)) => format!("`{}`", local.sym),
      Some(Calcit::Proc(proc)) => format!("`{proc}`"),
      _ => String::from("a multi-case callable"),
    };
    let prev_via_dependency = self.via_dependency;
    self.via_dependency = false;
    for effect in [Effect::State, Effect::Io] {
      if extra_case_effects.contains(&effect) {
        self.require(
          scope,
          effect,
          &format!("calls {callee_desc} whose selected case needs `:{}`", effect.feature()),
          near,
        );
      }
    }
    self.via_dependency = prev_via_dependency;
  }

  fn charge_pass_signature_callbacks(
    &mut self,
    signature: Option<&CalcitFnTypeAnnotation>,
    open_callback_slots: &[usize],
    args: &[&Calcit],
    scope: &Scope,
    near: Option<&NodeLocation>,
  ) {
    if signature.is_none() && open_callback_slots.is_empty() {
      return;
    }
    for (idx, arg) in args.iter().enumerate() {
      if matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
        break;
      }
      let slot = signature.and_then(|sig| signature_slot_type(sig, idx));
      if !slot.is_some_and(is_pass_slot) && !open_callback_slots.contains(&idx) {
        continue;
      }
      let mut collected = Vec::new();
      self.collect_callback_effects(arg, &self.local_callback_effects, &self.scope_types, &mut collected);
      for (effect, label) in collected {
        self.require(
          scope,
          effect,
          &format!(
            "passes {label}, which declares `:{}`, to a callback slot that runs it",
            effect.feature()
          ),
          near,
        );
      }
    }
  }

  fn local_schema_effects(&self, local: &CalcitLocal) -> HashSet<Effect> {
    self.local_schema_effects_in(local, &self.scope_types)
  }

  fn local_schema_effects_in(&self, local: &CalcitLocal, scope_types: &super::ScopeTypes) -> HashSet<Effect> {
    let type_info = if matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
      scope_types.get(&local.sym).unwrap_or(&local.type_info)
    } else {
      &local.type_info
    };
    resolve_fn_in_ns(self.ns, type_info)
      .map(|signature| declared_effects(&signature.features))
      .unwrap_or_default()
  }

  fn collect_callback_effects(
    &self,
    expr: &Calcit,
    let_effects: &BoundCallbackEffects,
    scope_types: &super::ScopeTypes,
    out: &mut Vec<(Effect, String)>,
  ) {
    match expr {
      Calcit::List(lambda) if matches!(lambda.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
        for effect in lambda_declared_effects(lambda) {
          out.push((effect, String::from("an inline lambda")));
        }
      }
      Calcit::Local(local) => {
        let label = format!("`{}`", local.sym);
        let mut seen = HashSet::new();
        for effect in self.local_schema_effects_in(local, scope_types) {
          if seen.insert(effect) {
            out.push((effect, label.clone()));
          }
        }
        if let Some(bound) = let_effects.get(&(local.sym.clone(), local.idx)) {
          for (effect, bound_label) in bound {
            if seen.insert(*effect) {
              out.push((*effect, bound_label.clone()));
            }
          }
        }
      }
      Calcit::List(items) => match items.first() {
        Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
          if let Some(then_branch) = items.get(2) {
            self.collect_callback_effects(then_branch, let_effects, scope_types, out);
          }
          if let Some(else_branch) = items.get(3) {
            self.collect_callback_effects(else_branch, let_effects, scope_types, out);
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          let mut inner = let_effects.clone();
          let mut inner_scope = scope_types.clone();
          if let Some(Calcit::List(binding)) = items.get(1)
            && let (Some(Calcit::Local(local)), Some(init)) = (binding.first(), binding.get(1))
          {
            self.apply_callback_assignments(init, &mut inner, scope_types);
            let mut bound = Vec::new();
            let label = format!("`{}`", local.sym);
            for effect in resolve_fn_in_ns(self.ns, &local.type_info)
              .map(|signature| declared_effects(&signature.features))
              .unwrap_or_default()
            {
              bound.push((effect, label.clone()));
            }
            self.collect_callback_effects(init, &inner, scope_types, &mut bound);
            inner.retain(|(name, _), _| name != &local.sym);
            inner.insert((local.sym.clone(), local.idx), bound);
            let init_type = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
              local.type_info.clone()
            } else {
              super::type_inference::resolve_type_value(init, scope_types).unwrap_or_else(|| local.type_info.clone())
            };
            inner_scope.insert(local.sym.clone(), init_type);
          }
          let body_len = items.len() - 2;
          for item in items.iter().skip(2).take(body_len.saturating_sub(1)) {
            self.apply_callback_assignments(item, &mut inner, &inner_scope);
          }
          if let Some(tail) = items.iter().last() {
            self.collect_callback_effects(tail, &inner, &inner_scope, out);
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          let branches: Vec<(&Calcit, &Calcit)> = if let Some(branches) = super::type_inference::preprocessed_match_branches(items) {
            branches
          } else {
            items
              .iter()
              .skip(2)
              .filter_map(|branch| match branch {
                Calcit::List(pair) if pair.len() == 2 => Some((&pair[0], &pair[1])),
                _ => None,
              })
              .collect()
          };
          for (pattern, body) in branches {
            let mut arm_let_effects = let_effects.clone();
            let mut arm_scope_types = scope_types.clone();
            shadow_pattern_in_callback_scope(pattern, &mut arm_let_effects, &mut arm_scope_types);
            self.collect_callback_effects(body, &arm_let_effects, &arm_scope_types, out);
          }
        }
        Some(Calcit::Import(import)) if import.ns.as_ref() == crate::calcit::CORE_NS && import.def.as_ref() == "do" => {
          if items.len() >= 2 {
            let mut inner = let_effects.clone();
            let stmt_count = items.len() - 1;
            for item in items.iter().skip(1).take(stmt_count.saturating_sub(1)) {
              self.apply_callback_assignments(item, &mut inner, scope_types);
            }
            if let Some(tail) = items.iter().last() {
              self.collect_callback_effects(tail, &inner, scope_types, out);
            }
          }
        }
        _ => {
          let call_head = if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CallSpread, _))) {
            items.get(1)
          } else {
            items.first()
          };
          let result_type = super::type_inference::resolve_type_value(expr, scope_types)
            .filter(|resolved| !matches!(resolved.as_ref(), CalcitTypeAnnotation::Dynamic))
            .or_else(|| {
              self
                .callee_signature_in(call_head, scope_types)
                .map(|signature| signature.return_type.clone())
            });
          if let Some(result_type) = result_type
            && let Some(signature) = resolve_fn_in_ns(self.ns, &result_type)
          {
            for effect in declared_effects(&signature.features) {
              out.push((effect, String::from("a callback returned by a call")));
            }
          }
        }
      },
      _ => {}
    }
  }

  /// Track `set!` / `calcit.js/set!` updates in sequential statements within
  /// `collect_callback_effects` (e.g. inside `do` or `CoreLet` bodies) without
  /// leaking inner shadowed bindings.
  fn apply_callback_assignments(&self, stmt: &Calcit, let_effects: &mut BoundCallbackEffects, scope_types: &super::ScopeTypes) {
    let Calcit::List(items) = stmt else {
      return;
    };
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::HintFn | CalcitSyntax::Quote, _)) => {}
      Some(head) if super::is_local_assignment(head) => {
        if let (Some(Calcit::Local(target)), Some(rhs)) = (items.get(1), items.get(2)) {
          let mut rhs_effects = Vec::new();
          self.collect_callback_effects(rhs, let_effects, scope_types, &mut rhs_effects);
          if !rhs_effects.is_empty() {
            let entry = let_effects.entry((target.sym.clone(), target.idx)).or_default();
            for effect_entry in rhs_effects {
              if !entry.contains(&effect_entry) {
                entry.push(effect_entry);
              }
            }
          }
        }
      }
      Some(Calcit::Import(import)) if import.ns.as_ref() == crate::calcit::CORE_NS && import.def.as_ref() == "do" => {
        for item in items.iter().skip(1) {
          self.apply_callback_assignments(item, let_effects, scope_types);
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
        if let Some(then_branch) = items.get(2) {
          self.apply_callback_assignments(then_branch, let_effects, scope_types);
        }
        if let Some(else_branch) = items.get(3) {
          self.apply_callback_assignments(else_branch, let_effects, scope_types);
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
        if let Some(Calcit::List(binding)) = items.get(1)
          && let (Some(Calcit::Local(local)), Some(init)) = (binding.first(), binding.get(1))
        {
          self.apply_callback_assignments(init, let_effects, scope_types);
          let mut inner = let_effects.clone();
          let mut inner_scope = scope_types.clone();
          let mut bound = Vec::new();
          let label = format!("`{}`", local.sym);
          for effect in resolve_fn_in_ns(self.ns, &local.type_info)
            .map(|signature| declared_effects(&signature.features))
            .unwrap_or_default()
          {
            bound.push((effect, label.clone()));
          }
          self.collect_callback_effects(init, let_effects, scope_types, &mut bound);
          inner.retain(|(name, _), _| name != &local.sym);
          inner.insert((local.sym.clone(), local.idx), bound);
          let init_type = if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
            local.type_info.clone()
          } else {
            super::type_inference::resolve_type_value(init, scope_types).unwrap_or_else(|| local.type_info.clone())
          };
          inner_scope.insert(local.sym.clone(), init_type);
          for item in items.iter().skip(2) {
            self.apply_callback_assignments(item, &mut inner, &inner_scope);
          }
          merge_outer_callback_effects(let_effects, &inner, |sym| sym == &local.sym);
        } else {
          for item in items.iter().skip(2) {
            self.apply_callback_assignments(item, let_effects, scope_types);
          }
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
        let branches: Vec<(&Calcit, &Calcit)> = if let Some(branches) = super::type_inference::preprocessed_match_branches(items) {
          branches
        } else {
          items
            .iter()
            .skip(2)
            .filter_map(|branch| match branch {
              Calcit::List(pair) if pair.len() == 2 => Some((&pair[0], &pair[1])),
              _ => None,
            })
            .collect()
        };
        let base_effects = let_effects.clone();
        for (pattern, body) in branches {
          let mut arm_effects = base_effects.clone();
          let mut arm_scope = scope_types.clone();
          let mut pattern_shadowed = HashSet::new();
          collect_pattern_bound_names(pattern, &mut pattern_shadowed);
          shadow_pattern_in_callback_scope(pattern, &mut arm_effects, &mut arm_scope);
          self.apply_callback_assignments(body, &mut arm_effects, &arm_scope);
          merge_outer_callback_effects(let_effects, &arm_effects, |sym| pattern_shadowed.contains(sym));
        }
      }
      _ => {}
    }
  }

  fn resolve_trait_for_call(&self, form: &Calcit) -> Option<Arc<CalcitTrait>> {
    match form {
      Calcit::Trait(trait_def) => Some(trait_def.clone()),
      Calcit::Import(import) => match program::lookup_runtime_ready(&import.ns, &import.def) {
        Some(Calcit::Trait(trait_def)) => Some(trait_def),
        Some(_) => None,
        None => match super::type_inference::resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
          Some(Calcit::Trait(trait_def)) => Some(trait_def),
          Some(_) => None,
          None => super::lookup_source_backed_trait_def(&import.ns, &import.def)
            .map(|trait_def| Arc::new(trait_def.with_definition_ref(&import.ns, &import.def))),
        },
      },
      Calcit::Local(local) => self
        .scope_types
        .get(&local.sym)
        .and_then(|t| t.as_trait_definition())
        .or_else(|| local.type_info.as_trait_definition())
        .cloned()
        .map(Arc::new),
      _ => None,
    }
  }

  fn charge_trait_call_effects(&mut self, trait_args: &[&Calcit], scope: &Scope, near: Option<&NodeLocation>) {
    let Some(trait_arg) = trait_args.first().copied() else {
      return;
    };
    let Some(method_arg) = trait_args.get(1).copied() else {
      return;
    };
    let Some(trait_def) = self.resolve_trait_for_call(trait_arg) else {
      return;
    };
    let method_name = match method_arg {
      Calcit::Tag(name) => name.ref_str(),
      Calcit::Symbol { sym, .. } | Calcit::Str(sym) => sym.as_ref(),
      _ => return,
    };
    let Ok(reachable) = trait_def.normalized_reachable_traits() else {
      return;
    };
    for declaring in reachable {
      let Some(method_idx) = declaring.method_index(method_name) else {
        continue;
      };
      let Some(method_type) = declaring.method_types.get(method_idx) else {
        break;
      };
      let call_args: &[&Calcit] = if trait_args.len() >= 2 { &trait_args[2..] } else { &[] };
      self.charge_trait_declaring_effects(declaring.as_ref(), method_name, method_type, call_args, scope, near);
      break;
    }
  }

  fn charge_trait_declaring_effects(
    &mut self,
    declaring: &CalcitTrait,
    method_name: &str,
    method_type: &Arc<CalcitTypeAnnotation>,
    args: &[&Calcit],
    scope: &Scope,
    near: Option<&NodeLocation>,
  ) {
    if declaring.definition_ref.as_deref() == Some("calcit.core/FsPathOps")
      && matches!(
        method_name,
        "read-text" | "write-text!" | "read-bytes" | "write-bytes!" | "read-dir" | "walk-dir"
      )
    {
      let trigger = format!("uses FsPath .{method_name}");
      self.note_ambient_io(scope, &trigger, near);
      self.require(scope, Effect::Io, &trigger, near);
    }
    let resolved = super::resolve_trait_method_type(declaring, method_type.clone());
    let Some(signature) = resolved.resolve_to_nonoptional_fn() else {
      return;
    };
    let selected_case = if signature.cases.is_empty() {
      None
    } else {
      let trait_ns = declaring
        .definition_ref
        .as_deref()
        .and_then(|r| r.split_once('/').map(|(ns, _)| ns))
        .unwrap_or(self.ns);
      let args_list = crate::calcit::CalcitList::Vector(args.iter().copied().cloned().collect());
      super::checked_call_contract::select_fn_case(&signature, trait_ns, &args_list, &self.scope_types)
    };
    let effective_sig = selected_case.as_deref().unwrap_or_else(|| signature.as_ref());
    for effect in declared_effects(&effective_sig.features) {
      self.require(
        scope,
        effect,
        &format!(
          "calls trait method {} .{method_name}, which declares `:{}`",
          declaring.origin_label(),
          effect.feature()
        ),
        near,
      );
    }
    self.charge_pass_signature_callbacks(Some(effective_sig), &[], args, scope, near);
  }

  fn charge_import_effects(&mut self, import: &CalcitImport, scope: &Scope, near: Option<&NodeLocation>) {
    let core = import.ns.as_ref() == crate::calcit::CORE_NS;
    let has_source = !core && program::has_def_code(&import.ns, &import.def);
    let declared = if core {
      core_def_effects(&import.def)
    } else {
      if scope.top
        && has_source
        && let Some(summary) = self.summary.as_mut()
      {
        summary.deps.insert((import.ns.clone(), import.def.clone()));
      }
      schema_effects(lookup_non_core_import_schema(&import.ns, &import.def).as_ref())
    };
    self.via_dependency = has_source;
    if core && declared.contains(&Effect::Io) {
      self.note_ambient_io(scope, &format!("uses ambient host IO helper `{}/{}`", import.ns, import.def), near);
    }
    for effect in [Effect::State, Effect::Io] {
      if declared.contains(&effect) {
        self.require(
          scope,
          effect,
          &format!("uses {}/{}, which needs `:{}`", import.ns, import.def, effect.feature()),
          near,
        );
      }
    }
    self.via_dependency = false;
  }

  fn charge_resolved_entry(&mut self, entry: &Calcit, args: &[&Calcit], scope: &Scope, near: Option<&NodeLocation>) {
    match entry {
      Calcit::Proc(proc) => {
        if let Some(effect) = proc_effect(proc) {
          let trigger = format!("uses `{proc}`");
          if effect == Effect::Io {
            self.note_ambient_io(scope, &trigger, near);
          }
          self.require(scope, effect, &trigger, near);
        }
      }
      Calcit::Registered(name) => {
        if let Some(effect) = registered_effect(name) {
          let trigger = format!("uses `{name}`");
          if effect == Effect::Io {
            self.note_ambient_io(scope, &trigger, near);
          }
          self.require(scope, effect, &trigger, near);
        }
      }
      Calcit::Import(import) => {
        self.charge_import_effects(import, scope, near);
      }
      Calcit::Fn { info, .. } => {
        let core = info.def_ns.as_ref() == crate::calcit::CORE_NS;
        let declared = if core {
          core_def_effects(&info.name)
        } else {
          if scope.top
            && program::has_def_code(&info.def_ns, &info.name)
            && let Some(summary) = self.summary.as_mut()
          {
            summary.deps.insert((info.def_ns.clone(), info.name.clone()));
          }
          let mut effects = schema_effects(lookup_non_core_import_schema(&info.def_ns, &info.name).as_ref());
          if let Some(hint_sig) = body_hint_signature(info.body.iter()) {
            effects.extend(declared_effects(&hint_sig.features));
          }
          effects
        };
        if core && declared.contains(&Effect::Io) {
          self.note_ambient_io(scope, &format!("uses ambient host IO helper `{}/{}`", info.def_ns, info.name), near);
        }
        self.via_dependency = !core && program::has_def_code(&info.def_ns, &info.name);
        for effect in [Effect::State, Effect::Io] {
          if declared.contains(&effect) {
            self.require(
              scope,
              effect,
              &format!("uses {}/{}, which needs `:{}`", info.def_ns, info.name, effect.feature()),
              near,
            );
          }
        }
        self.via_dependency = false;
      }
      _ => {}
    }
    self.charge_pass_slot_callbacks(Some(entry), args, scope, near);
  }

  fn charge_method_call_effects(
    &mut self,
    method_name: &str,
    receiver_hint: &Arc<CalcitTypeAnnotation>,
    args: &[&Calcit],
    scope: &Scope,
    near: Option<&NodeLocation>,
  ) -> bool {
    let receiver_type = args
      .first()
      .and_then(|receiver| super::type_inference::resolve_type_value(receiver, &self.scope_types))
      .filter(|resolved| !matches!(resolved.as_ref(), CalcitTypeAnnotation::Dynamic))
      .unwrap_or_else(|| receiver_hint.clone());
    if method_name == "deref" && matches!(receiver_type.as_ref(), CalcitTypeAnnotation::Ref(_, _)) {
      self.check_ref_target(args.first().copied(), ".deref", scope, near);
      return true;
    }
    if matches!(receiver_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return false;
    }
    if let Some(impls) = super::get_impls_from_type(receiver_type.as_ref()) {
      if let super::ImplMethodResolution::Selected(candidate) = super::resolve_impl_method(receiver_type.as_ref(), &impls, method_name)
      {
        self.charge_resolved_entry(candidate.entry, args, scope, near);
        if let Calcit::Fn { info, .. } = candidate.entry
          && info.def_ns.as_ref() != crate::calcit::CORE_NS
          && !program::has_def_code(&info.def_ns, &info.name)
          && body_hint_signature(info.body.iter()).is_none()
          && let Some(origin) = candidate.impl_value.origin()
          && let Some(idx) = origin.method_index(method_name)
          && let Some(method_type) = origin.method_types.get(idx)
        {
          self.charge_trait_declaring_effects(origin.as_ref(), method_name, method_type, args, scope, near);
        }
      }
      return false;
    }
    if let Some(traits) = super::trait_list_for_receiver(receiver_type.as_ref(), &self.scope_types)
      && let super::TraitMethodResolution::Selected(candidate) = super::resolve_trait_method(&traits, method_name)
    {
      self.charge_trait_declaring_effects(candidate.trait_def.as_ref(), method_name, &candidate.method_type, args, scope, near);
    }
    false
  }

  fn bind_match_pattern_locals(&mut self, pattern: &Calcit) {
    match pattern {
      Calcit::Local(local) => {
        self.shadow(&local.sym);
        self.scope_types.insert(local.sym.clone(), local.type_info.clone());
      }
      Calcit::Symbol { sym, .. } if sym.as_ref() != "_" => {
        self.shadow(sym);
        self.scope_types.insert(sym.clone(), crate::calcit::DYNAMIC_TYPE.clone());
      }
      Calcit::List(parts) => {
        for part in parts.iter() {
          self.bind_match_pattern_locals(part);
        }
      }
      _ => {}
    }
  }

  /// Forget local Ref, HOF-slot, and bound callback-effect provenance for every binding named `sym`.
  fn shadow(&mut self, sym: &Arc<str>) {
    self.local_refs.retain(|(name, _)| name != sym);
    self.local_open_callback_slots.retain(|(name, _), _| name != sym);
    self.local_callback_effects.retain(|(name, _), _| name != sym);
  }

  /// A nested function keeps the enclosing scope unless its own hint declares
  /// `:state` or `:io`; then its body is checked against that declaration.
  fn walk_lambda(&mut self, items: &crate::calcit::CalcitList, scope: &Scope, near: Option<&NodeLocation>) {
    // Parameters shadow outer local Refs and types of the same name inside the body.
    let saved_refs = self.local_refs.clone();
    let saved_slots = self.local_open_callback_slots.clone();
    let saved_callbacks = self.local_callback_effects.clone();
    let saved_types = self.scope_types.clone();
    if let Some(lambda_sig) = lambda_declared_signature(items) {
      self.scope_types.bind_function_generics(&lambda_sig, self.ns);
    }
    if let Some(Calcit::List(params)) = items.get(2) {
      for param in params.iter() {
        match param {
          Calcit::Local(local) => {
            self.shadow(&local.sym);
            self.scope_types.bind_parameter(local.sym.clone(), local.type_info.clone());
          }
          Calcit::Symbol { sym, .. } => {
            self.shadow(sym);
            self.scope_types.shadow_parameter(sym);
          }
          _ => {}
        }
      }
    }
    let own = lambda_declared_effects(items);
    let body = items.iter().skip(3);
    match Some(own).filter(|effects| !effects.is_empty()) {
      Some(declared) => {
        let name = match items.get(1) {
          Some(Calcit::Symbol { sym, .. }) => sym.to_string(),
          _ => String::from("fn"),
        };
        let inner = Scope {
          owner: format!("{} (lambda `{name}`)", scope.owner),
          declared,
          top: false,
        };
        for item in body {
          self.walk(item, &inner, near);
        }
      }
      None => {
        for item in body {
          self.walk(item, scope, near);
        }
      }
    }
    self.local_refs = saved_refs;
    self.local_open_callback_slots = saved_slots;
    self.local_callback_effects = saved_callbacks;
    self.scope_types = saved_types;
  }

  fn check_ref_target(&mut self, target: Option<&Calcit>, operation: &str, scope: &Scope, near: Option<&NodeLocation>) {
    match target {
      Some(Calcit::Local(local)) if self.local_refs.contains(&(local.sym.clone(), local.idx)) => {}
      Some(Calcit::Import(import)) => self.require(
        scope,
        Effect::State,
        &format!("uses `{operation}` on global Ref `{}/{}`", import.ns, import.def),
        near,
      ),
      Some(Calcit::Local(local)) => self.require(
        scope,
        Effect::State,
        &format!("uses `{operation}` on `{}`, a Ref not created in this function", local.sym),
        near,
      ),
      // A Ref built right here, e.g. `(deref (ref 0))`, is local to this function.
      Some(other) if is_ref_constructor(other) => self.walk(other, scope, near),
      Some(other) => {
        self.require(scope, Effect::State, &format!("uses `{operation}`"), near);
        self.walk(other, scope, near);
      }
      None => {}
    }
  }

  fn check_local_call(&mut self, local: &CalcitLocal, scope: &Scope, near: Option<&NodeLocation>) {
    for effect in self.local_schema_effects(local) {
      self.require(
        scope,
        effect,
        &format!("calls `{}` whose Fn type declares `:{}`", local.sym, effect.feature()),
        near,
      );
    }
    if let Some(bound) = self.local_callback_effects.get(&(local.sym.clone(), local.idx)).cloned() {
      for (effect, label) in bound {
        self.require(
          scope,
          effect,
          &format!("calls `{}` (bound to {label}, which declares `:{}`)", local.sym, effect.feature()),
          near,
        );
      }
    }
  }

  fn require(&mut self, scope: &Scope, effect: Effect, trigger: &str, near: Option<&NodeLocation>) {
    if effect == Effect::State {
      self.note_global_state(scope, trigger, near);
    }
    if self.only_entry_policies {
      return;
    }
    if scope.top
      && !self.via_dependency
      && let Some(summary) = self.summary.as_mut()
    {
      match effect {
        Effect::State => summary.state = true,
        Effect::Io => summary.io = true,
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
    let (label, code) = if policy == FeaturePolicy::Error {
      ("[Error]", error)
    } else {
      ("[Warn]", warning)
    };
    let alternative = match effect {
      Effect::State => "pass the value in as an argument",
      Effect::Io => "use `dbg` for temporary debug output",
    };
    let message = format!(
      "{label} {} {trigger} but its Fn schema does not declare `:{feature}`; {alternative}, or add the feature: calcit edit schema '{}/{}' --add-feature {feature}",
      scope.owner, self.ns, self.def
    );
    let location = near.cloned().unwrap_or_else(|| self.fallback_location());
    self.advisories.push(LocatedWarning::new_with_detail(
      message,
      location,
      Some(code.to_owned()),
      Some(format!(
        "`:state` / `:io` propagate to callers; `calcit fix --rule effect-features-v1` adds every missing one at once; set `:feature-policy` `:{feature}` on the entry to control this check"
      )),
    ));
  }

  fn note_global_state(&mut self, scope: &Scope, trigger: &str, near: Option<&NodeLocation>) {
    let policy = program::configured_feature_policy(GLOBAL_STATE_POLICY).unwrap_or(FeaturePolicy::Allow);
    if policy == FeaturePolicy::Allow || self.global_state_reported {
      return;
    }
    self.global_state_reported = true;
    let (label, code) = if policy == FeaturePolicy::Error {
      ("[Error]", GLOBAL_STATE_ERROR)
    } else {
      ("[Warn]", GLOBAL_STATE_WARNING)
    };
    let location = near.cloned().unwrap_or_else(|| self.fallback_location());
    self.advisories.push(LocatedWarning::new_with_detail(
      format!(
        "{label} {} {trigger}, which the active entry's `:feature-policy` `:global-state` does not allow; pass state explicitly or externalize it to a host capability for stateless scaling",
        scope.owner
      ),
      location,
      Some(code.to_owned()),
      None,
    ));
  }

  fn note_trap(&mut self, scope: &Scope, trigger: &str, near: Option<&NodeLocation>) {
    let policy = program::configured_feature_policy(TRAP_POLICY).unwrap_or(FeaturePolicy::Allow);
    if policy == FeaturePolicy::Allow || self.trap_reported {
      return;
    }
    self.trap_reported = true;
    let (label, code) = if policy == FeaturePolicy::Error {
      ("[Error]", TRAP_POLICY_ERROR)
    } else {
      ("[Warn]", TRAP_POLICY_WARNING)
    };
    let location = near.cloned().unwrap_or_else(|| self.fallback_location());
    self.advisories.push(LocatedWarning::new_with_detail(
      format!(
        "{label} {} {trigger}, which the active entry's `:feature-policy` `:trap` does not allow",
        scope.owner
      ),
      location,
      Some(code.to_owned()),
      Some(
        "WASM traps abort the component instance without structured errors; prefer total functions returning `Result<T, E>` or `Option<T>` (`match` / `let?` / `.unwrap-or`)".to_owned(),
      ),
    ));
  }

  fn note_ambient_io(&mut self, scope: &Scope, trigger: &str, near: Option<&NodeLocation>) {
    let policy = program::configured_feature_policy(AMBIENT_IO_POLICY).unwrap_or(FeaturePolicy::Allow);
    if policy == FeaturePolicy::Allow || self.ambient_io_reported {
      return;
    }
    self.ambient_io_reported = true;
    let (label, code) = if policy == FeaturePolicy::Error {
      ("[Error]", AMBIENT_IO_POLICY_ERROR)
    } else {
      ("[Warn]", AMBIENT_IO_POLICY_WARNING)
    };
    let location = near.cloned().unwrap_or_else(|| self.fallback_location());
    self.advisories.push(LocatedWarning::new_with_detail(
      format!(
        "{label} {} {trigger}, which the active entry's `:feature-policy` `:ambient-io` does not allow",
        scope.owner
      ),
      location,
      Some(code.to_owned()),
      Some(
        "cloud-native WASI components use explicit capability injection (`defwasm-import` for `wasi:logging`, `wasi:config`, `wasi:keyvalue`, `wasi:clocks`, etc.) instead of ambient `calcit.core` host IO primitives".to_owned(),
      ),
    ));
  }

  fn note_dbg(&mut self, near: Option<&NodeLocation>) {
    if self.only_entry_policies {
      return;
    }
    let policy = program::configured_feature_policy(DBG_POLICY).unwrap_or(FeaturePolicy::Allow);
    if policy == FeaturePolicy::Allow || self.dbg_reported {
      return;
    }
    self.dbg_reported = true;
    let (label, code) = if policy == FeaturePolicy::Error {
      ("[Error]", DBG_IN_ENTRY_ERROR)
    } else {
      ("[Warn]", DBG_IN_ENTRY_WARNING)
    };
    let location = near.cloned().unwrap_or_else(|| self.fallback_location());
    self.advisories.push(LocatedWarning::new_with_detail(
      format!(
        "{label} {}/{} uses `dbg`, which the active entry's `:feature-policy` `:dbg` does not allow; remove the debug output before release",
        self.ns, self.def
      ),
      location,
      Some(code.to_owned()),
      None,
    ));
  }
}

/// Effects of a core function, read from its source: core wrappers such as
/// `read-file`, `get-env` or `deref` are thin layers over effect procs and do
/// not all declare features in their schemas. Macros are skipped, their
/// expansions are checked where they are used.
fn core_def_effects(def: &str) -> HashSet<Effect> {
  static CACHE: LazyLock<Mutex<HashMap<Arc<str>, HashSet<Effect>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
  if let Some(found) = CACHE.lock().expect("core effects cache").get(def) {
    return found.clone();
  }
  let mut visiting = HashSet::new();
  let found = scan_core_def(def, &mut visiting);
  CACHE.lock().expect("core effects cache").insert(Arc::from(def), found.clone());
  found
}

fn scan_core_def(def: &str, visiting: &mut HashSet<String>) -> HashSet<Effect> {
  let mut found = HashSet::new();
  if !visiting.insert(def.to_owned()) {
    return found;
  }
  if let CalcitTypeAnnotation::Fn(signature) = program::lookup_def_schema(crate::calcit::CORE_NS, def).as_ref() {
    found.extend(declared_effects(&signature.features));
  }
  let Some(code) = program::lookup_def_code(crate::calcit::CORE_NS, def) else {
    return found;
  };
  // Only functions and plain aliases (`read-file` is `&read-file`) carry
  // effects; macros expand where they are used, and values such as structs or
  // impl tables only hold method references.
  if matches!(&code, Calcit::List(items) if !matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defn")) {
    return found;
  }
  scan_core_code(&code, &mut found, visiting);
  found
}

fn scan_core_code(code: &Calcit, found: &mut HashSet<Effect>, visiting: &mut HashSet<String>) {
  match code {
    Calcit::Symbol { sym, .. } => {
      if let Some(proc) = CalcitProc::parse_source_proc(sym) {
        found.extend(proc_effect(&proc));
      } else if let Some(effect) = registered_effect(sym) {
        found.insert(effect);
      } else if sym.as_ref() == "reset!" {
        found.insert(Effect::State);
      } else if program::has_def_code(crate::calcit::CORE_NS, sym) {
        found.extend(scan_core_def(sym, visiting));
      }
    }
    Calcit::Proc(proc) => found.extend(proc_effect(proc)),
    Calcit::Registered(name) => found.extend(registered_effect(name)),
    Calcit::Syntax(CalcitSyntax::Reset, _) => {
      found.insert(Effect::State);
    }
    Calcit::List(items) => {
      if matches!(
        items.first(),
        Some(Calcit::Syntax(
          CalcitSyntax::Quote | CalcitSyntax::HintFn | CalcitSyntax::AssertType,
          _
        ))
      ) || matches!(
        items.first(),
        Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "quote" || CalcitSyntax::is_fn_type_head(sym.as_ref()) || sym.as_ref() == "assert-type"
      ) {
        return;
      }
      for item in items.iter() {
        scan_core_code(item, found, visiting);
      }
    }
    _ => {}
  }
}

/// The schema of a core function called at `head`, when it has one.
/// Core functions whose callback is declared `Dynamic` but called before
/// they return; type checking narrows these slots to a callback with the
/// same pass-through treatment (`carry_callback_slot_features`).
fn core_open_callback_slots(head: Option<&Calcit>) -> &'static [usize] {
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

impl Checker<'_> {
  /// The declared signature of the callable at `head`: a core function or proc,
  /// project definition, local binding, inline lambda, or direct `Fn`.
  fn callee_signature(&self, head: Option<&Calcit>) -> Option<Arc<CalcitFnTypeAnnotation>> {
    self.callee_signature_in(head, &self.scope_types)
  }

  fn callee_signature_in(&self, head: Option<&Calcit>, scope_types: &super::ScopeTypes) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let def = match head? {
      Calcit::Import(import) if import.ns.as_ref() != crate::calcit::CORE_NS => {
        return lookup_non_core_import_schema(&import.ns, &import.def).resolve_to_fn();
      }
      Calcit::Import(import) => import.def.to_string(),
      Calcit::Local(local) => {
        let type_info = if matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
          scope_types.get(&local.sym).unwrap_or(&local.type_info)
        } else {
          &local.type_info
        };
        return resolve_fn_in_ns(self.ns, type_info);
      }
      Calcit::List(lambda) if matches!(lambda.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
        return lambda_declared_signature(lambda);
      }
      Calcit::List(items) => {
        if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _))) && items.len() >= 3 {
          let expr = head.expect("matched Some");
          return super::type_inference::resolve_type_value(expr, scope_types)
            .filter(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic))
            .and_then(|ty| resolve_fn_in_ns(self.ns, &ty));
        }
        if let Some(Calcit::Import(import)) = items.first()
          && import.ns.as_ref() == crate::calcit::CORE_NS
          && import.def.as_ref() == "do"
        {
          let tail = (items.len() >= 2).then(|| &items[items.len() - 1]);
          return tail.and_then(|expr| {
            super::type_inference::resolve_type_value(expr, scope_types)
              .filter(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic))
              .and_then(|ty| resolve_fn_in_ns(self.ns, &ty))
              .or_else(|| self.callee_signature_in(Some(expr), scope_types))
          });
        }
        let expr = head.expect("matched Some");
        if let Some(ty) = super::type_inference::resolve_type_value(expr, scope_types)
          .filter(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic))
          && let Some(sig) = resolve_fn_in_ns(self.ns, &ty)
        {
          return Some(sig);
        }
        let call_head = if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CallSpread, _))) {
          items.get(1)
        } else {
          items.first()
        };
        let return_type = self.callee_signature_in(call_head, scope_types)?.return_type.clone();
        return resolve_fn_in_ns(self.ns, &return_type);
      }
      Calcit::Fn { info, .. } => {
        return if info.def_ns.as_ref() == crate::calcit::CORE_NS {
          program::lookup_def_schema(crate::calcit::CORE_NS, &info.name).resolve_to_fn()
        } else {
          lookup_non_core_import_schema(&info.def_ns, &info.name)
            .resolve_to_fn()
            .or_else(|| body_hint_signature(info.body.iter()))
            .or_else(|| CalcitTypeAnnotation::from_calcit_fn(info).resolve_to_fn())
        };
      }
      Calcit::Proc(proc) => {
        if let Some(found) = program::lookup_def_schema(crate::calcit::CORE_NS, proc.as_ref()).resolve_to_fn() {
          return Some(found);
        }
        let contract = proc.get_type_signature()?;
        return CalcitTypeAnnotation::from_proc_parts(contract.arg_types.clone(), contract.return_type.clone(), proc.arity())
          .resolve_to_fn();
      }
      _ => return None,
    };
    program::lookup_def_schema(crate::calcit::CORE_NS, &def).resolve_to_fn()
  }
}

fn signature_slot_type(sig: &CalcitFnTypeAnnotation, idx: usize) -> Option<&CalcitTypeAnnotation> {
  let raw = sig
    .arg_types
    .get(idx)
    .or_else(|| {
      sig
        .arg_types
        .last()
        .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
    })
    .or(sig.rest_type.as_ref())?;
  Some(match raw.as_ref() {
    CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
    other => other,
  })
}

fn collect_pattern_bound_names(pattern: &Calcit, out: &mut HashSet<Arc<str>>) {
  match pattern {
    Calcit::Local(local) => {
      out.insert(local.sym.clone());
    }
    Calcit::Symbol { sym, .. } if sym.as_ref() != "_" => {
      out.insert(sym.clone());
    }
    Calcit::List(parts) => {
      for part in parts.iter() {
        collect_pattern_bound_names(part, out);
      }
    }
    _ => {}
  }
}

fn merge_outer_callback_effects(
  target: &mut BoundCallbackEffects,
  inner: &BoundCallbackEffects,
  is_shadowed: impl Fn(&Arc<str>) -> bool,
) {
  for ((sym, idx), effects) in inner {
    if is_shadowed(sym) {
      continue;
    }
    let entry = target.entry((sym.clone(), *idx)).or_default();
    for effect_entry in effects {
      if !entry.contains(effect_entry) {
        entry.push(effect_entry.clone());
      }
    }
  }
}

fn shadow_pattern_in_callback_scope(pattern: &Calcit, let_effects: &mut BoundCallbackEffects, scope_types: &mut super::ScopeTypes) {
  match pattern {
    Calcit::Local(local) => {
      let_effects.retain(|(name, _), _| name != &local.sym);
      scope_types.insert(local.sym.clone(), local.type_info.clone());
    }
    Calcit::Symbol { sym, .. } if sym.as_ref() != "_" => {
      let_effects.retain(|(name, _), _| name != sym);
      scope_types.insert(sym.clone(), crate::calcit::DYNAMIC_TYPE.clone());
    }
    Calcit::List(parts) => {
      for part in parts.iter() {
        shadow_pattern_in_callback_scope(part, let_effects, scope_types);
      }
    }
    _ => {}
  }
}

/// Core callback slots that run the callback before returning: marked
/// `:pass`, or a bare `Fn` (`any?`, `filter`, `every?`, ...).
fn is_pass_slot(slot: &CalcitTypeAnnotation) -> bool {
  matches!(slot, CalcitTypeAnnotation::DynFn)
    || slot.resolve_to_fn().is_some_and(|signature| {
      signature
        .features
        .iter()
        .any(|feature| feature.ref_str() == crate::calcit::PASS_EFFECTS_FEATURE)
    })
}

fn body_hint_signature<'a>(mut body: impl Iterator<Item = &'a Calcit>) -> Option<Arc<CalcitFnTypeAnnotation>> {
  body.find_map(|item| match item {
    Calcit::List(hint) => match hint.call_kind() {
      CalcitCallKind::TypedFnHint(signature, _) => Some(signature.clone()),
      _ => None,
    },
    _ => None,
  })
}

fn lambda_declared_signature(items: &crate::calcit::CalcitList) -> Option<Arc<CalcitFnTypeAnnotation>> {
  body_hint_signature(items.iter().skip(3))
}

/// Effects declared by a nested `defn`'s own `hint-fn`, if any.
fn lambda_declared_effects(items: &crate::calcit::CalcitList) -> HashSet<Effect> {
  lambda_declared_signature(items)
    .map(|signature| declared_effects(&signature.features))
    .unwrap_or_default()
}

fn is_ref_constructor(form: &Calcit) -> bool {
  matches!(form, Calcit::List(items) if matches!(items.first(), Some(Calcit::Proc(CalcitProc::Ref))))
}

/// Trap-prone runtime procs disallowed when `:feature-policy (:trap :warn|:error)` is active.
fn proc_trap_reason(proc: &CalcitProc) -> Option<&'static str> {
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
fn import_trap_reason(import: &CalcitImport) -> Option<&'static str> {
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
fn method_trap_reason(method: &str) -> Option<&'static str> {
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitTypeAnnotation, SchemaKind};
  use crate::call_stack::CallStackList;
  use std::cell::RefCell;

  struct SummaryGuard;

  impl Drop for SummaryGuard {
    fn drop(&mut self) {
      let _ = take_effect_summaries();
    }
  }

  fn load_test_snapshot(snapshot_cirru: &str) -> crate::program::ProgramTestStateGuard {
    let guard = crate::program::lock_program_test_state();
    let _ = super::super::take_advisories();
    let core = crate::load_core_snapshot().expect("embedded core");
    let edn = cirru_edn::parse(snapshot_cirru).expect("snapshot EDN should parse");
    let snap = crate::snapshot::load_snapshot_data(&edn, "<effect-test>").expect("snapshot should load");
    let mut data = crate::program::extract_program_data(&core).expect("core source");
    data.extend(crate::program::extract_program_data(&snap).expect("test source"));
    *crate::program::PROGRAM_CODE_DATA.write().expect("program code lock") = data;
    guard
  }

  fn compile_def_warnings(ns: &str, def: &str) -> Vec<LocatedWarning> {
    let _ = super::super::take_advisories();
    let warnings = RefCell::new(vec![]);
    let stack = CallStackList::default();
    super::super::ensure_ns_def_compiled(ns, def, &warnings, &stack).expect("definition should compile");
    let _ = super::super::take_advisories();
    let compiled = crate::program::lookup_compiled_def(ns, def).expect("compiled def");
    check_definition(ns, def, &compiled.preprocessed_code)
  }

  fn warning_codes(warnings: &[LocatedWarning]) -> Vec<String> {
    warnings.iter().filter_map(|w| w.code().map(str::to_owned)).collect()
  }

  #[test]
  fn signature_slot_type_unwraps_variadic_and_extends_trailing_slots() {
    let pass_fn = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::from([cirru_edn::EdnTag::from("pass")])),
    })));
    let sig = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![
        Arc::new(CalcitTypeAnnotation::Number),
        Arc::new(CalcitTypeAnnotation::Variadic(pass_fn.clone())),
      ],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };

    assert_eq!(signature_slot_type(&sig, 0), Some(&CalcitTypeAnnotation::Number));
    assert!(!is_pass_slot(signature_slot_type(&sig, 0).unwrap()));
    assert_eq!(signature_slot_type(&sig, 1), Some(pass_fn.as_ref()));
    assert!(is_pass_slot(signature_slot_type(&sig, 1).unwrap()));
    assert_eq!(signature_slot_type(&sig, 2), Some(pass_fn.as_ref()));
    assert!(is_pass_slot(signature_slot_type(&sig, 2).unwrap()));
  }

  #[test]
  fn variadic_pass_slot_charges_first_and_subsequent_callbacks() {
    let snapshot = r#"
{}
  :about "|variadic pass test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.variadic/main!) (:reload-fn 'demo.variadic/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.variadic
    %{} 'FileEntry
      :defs $ {}
        '*g $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *g 0
          :schema $ quote $ Ref Number
        'run-many $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn run-many (n & fns)
            each fns $ fn (f) (f)
          :schema $ quote $ Fn Number (& (Fn (-> Unit) (:features :pass))) (-> Unit)
        'call-first-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn call-first-io ()
            run-many 1 $ fn ()
              hint-fn $ Fn (-> Unit) (:features :io)
              get-args
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'call-second-state $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn call-second-state ()
            run-many 1
              fn () &unit
              fn ()
                hint-fn $ Fn (-> Unit) (:features :state)
                deref *g
                , &unit
          :schema $ quote $ Fn (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.variadic
"#;
    let _guard = load_test_snapshot(snapshot);
    let first_codes = warning_codes(&compile_def_warnings("demo.variadic", "call-first-io"));
    assert_eq!(first_codes, vec![IO_FEATURE_ERROR], "first variadic callback should charge :io");
    let second_codes = warning_codes(&compile_def_warnings("demo.variadic", "call-second-state"));
    assert_eq!(
      second_codes,
      vec![STATE_FEATURE_ERROR],
      "subsequent variadic callback should charge :state"
    );
  }

  #[test]
  fn cases_overload_selects_case_pass_slots_and_case_effects() {
    let snapshot = r#"
{}
  :about "|cases overload test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.cases/main!) (:reload-fn 'demo.cases/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.cases
    %{} 'FileEntry
      :defs $ {}
        '*g $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *g 0
          :schema $ quote $ Ref Number
        'poly-hof $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn poly-hof (x cb)
            cond
              (number? x) (cb)
              true &unit
          :schema $ quote $ Fn Dynamic (Fn (-> Unit)) (-> Unit) (:open :reflect)
            :cases
              Fn Number (Fn (-> Unit) (:features :pass)) (-> Unit)
              Fn String (Fn (-> Unit)) (-> Unit)
        'poly-effect $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn poly-effect (x)
            cond
              (number? x) 1
              true 2
          :schema $ quote $ Fn Dynamic (-> Number) (:open :reflect)
            :cases
              Fn Number (-> Number)
              Fn String (-> Number) (:features :io)
        'uses-pass-case-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-pass-case-io ()
            poly-hof 1 $ fn ()
              hint-fn $ Fn (-> Unit) (:features :io)
              get-args
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'uses-pass-case-state $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-pass-case-state ()
            poly-hof 1 $ fn ()
              hint-fn $ Fn (-> Unit) (:features :state)
              deref *g
              , &unit
          :schema $ quote $ Fn (-> Unit)
        'uses-non-pass-case $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-non-pass-case ()
            poly-hof |ok $ fn () &unit
          :schema $ quote $ Fn (-> Unit)
        'calls-pure-case $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn calls-pure-case ()
            poly-effect 1
          :schema $ quote $ Fn (-> Number)
        'calls-io-case $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn calls-io-case ()
            poly-effect |hi
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.cases
"#;
    let _guard = load_test_snapshot(snapshot);
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.cases", "uses-pass-case-io")),
      vec![IO_FEATURE_ERROR]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.cases", "uses-pass-case-state")),
      vec![STATE_FEATURE_ERROR]
    );
    assert!(
      compile_def_warnings("demo.cases", "uses-non-pass-case").is_empty(),
      "non-pass overload must stay unaffected"
    );
    assert!(
      compile_def_warnings("demo.cases", "calls-pure-case").is_empty(),
      "pure overload must stay pure"
    );

    start_effect_summaries();
    let _summary_guard = SummaryGuard;
    let io_case_codes = warning_codes(&compile_def_warnings("demo.cases", "calls-io-case"));
    assert_eq!(io_case_codes, vec![IO_FEATURE_ERROR]);
    let summaries = take_effect_summaries();
    let summary = summaries
      .get(&(Arc::from("demo.cases"), Arc::from("calls-io-case")))
      .expect("summary recorded for calls-io-case");
    assert!(
      summary.io && !summary.state,
      "extra selected-case effect must record direct summary.io for fixpoint: {summary:?}"
    );
  }

  #[test]
  fn match_callback_effects_charge_arms_and_respect_pattern_shadowing() {
    let snapshot = r#"
{}
  :about "|match callback effects test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.match/main!) (:reload-fn 'demo.match/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.match
    %{} 'FileEntry
      :defs $ {}
        '*g $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *g 0
          :schema $ quote $ Ref Number
        'pass-mixed-match $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pass-mixed-match (opt)
            each ([] 1) $ fn (_)
              let
                  cb $ match opt
                    (:some _) $ fn ()
                      hint-fn $ Fn (-> Unit) (:features :state)
                      deref *g
                      , &unit
                    (:none) $ fn ()
                      hint-fn $ Fn (-> Unit) (:features :io)
                      get-args
                      , &unit
                (cb)
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'pass-direct-match-to-each $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pass-direct-match-to-each (opt)
            each ([] 1) $ match opt
              (:some _) $ fn (n)
                hint-fn $ Fn Number (-> Unit) (:features :state)
                deref *g
                , &unit
              (:none) $ fn (n)
                hint-fn $ Fn Number (-> Unit) (:features :io)
                get-args
                , &unit
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'invoke-match-directly $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn invoke-match-directly (opt)
            (match opt
              (:some _) $ fn ()
                hint-fn $ Fn (-> Unit) (:features :state)
                deref *g
                , &unit
              (:none) $ fn ()
                hint-fn $ Fn (-> Unit) (:features :io)
                get-args
                , &unit)
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'shadowed-pattern-stays-pure $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-pattern-stays-pure (opt)
            let
                cb $ fn (n)
                  hint-fn $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
              each ([] 1) $ match opt
                (:some cb) cb
                (:none) $ fn (n) &unit
          :schema $ quote $ Fn (Option (Fn Number (-> Unit))) (-> Unit)
        'unshadowed-outer-cb-charges $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn unshadowed-outer-cb-charges (opt)
            let
                cb $ fn (n)
                  hint-fn $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
              each ([] 1) $ match opt
                (:some _) cb
                (:none) $ fn (n) &unit
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.match
"#;
    let _guard = load_test_snapshot(snapshot);
    let direct_each = warning_codes(&compile_def_warnings("demo.match", "pass-direct-match-to-each"));
    assert!(
      direct_each.contains(&STATE_FEATURE_ERROR.to_owned()) && direct_each.contains(&IO_FEATURE_ERROR.to_owned()),
      "expected both :state and :io from indexed match passed to each, got {direct_each:?}"
    );
    let invoke_match = warning_codes(&compile_def_warnings("demo.match", "invoke-match-directly"));
    assert!(
      invoke_match.contains(&STATE_FEATURE_ERROR.to_owned()) && invoke_match.contains(&IO_FEATURE_ERROR.to_owned()),
      "expected both :state and :io from immediately invoked match, got {invoke_match:?}"
    );
    let pass_mixed = warning_codes(&compile_def_warnings("demo.match", "pass-mixed-match"));
    assert!(
      pass_mixed.contains(&STATE_FEATURE_ERROR.to_owned()) && pass_mixed.contains(&IO_FEATURE_ERROR.to_owned()),
      "expected both :state and :io from match bound in let and called, got {pass_mixed:?}"
    );
    assert!(
      compile_def_warnings("demo.match", "shadowed-pattern-stays-pure").is_empty(),
      "pattern variable `cb` must shadow outer `cb` in match arm"
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.match", "unshadowed-outer-cb-charges")),
      vec![IO_FEATURE_ERROR]
    );
  }

  #[test]
  fn let_bound_callback_effects_and_set_rebinding_track_usage_precisely() {
    let snapshot = r#"
{}
  :about "|let and set! callback effects test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.let-set/main!) (:reload-fn 'demo.let-set/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.let-set
    %{} 'FileEntry
      :defs $ {}
        '*g $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *g 0
          :schema $ quote $ Ref Number
        'call-joined-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn call-joined-let (flag)
            let
                cb $ if flag
                  fn ()
                    hint-fn $ Fn (-> Unit) (:features :state)
                    deref *g
                    , &unit
                  fn ()
                    hint-fn $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
              (cb)
          :schema $ quote $ Fn Bool (-> Unit)
        'pass-joined-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pass-joined-let (flag)
            let
                cb $ if flag
                  fn (n)
                    hint-fn $ Fn Number (-> Unit) (:features :state)
                    deref *g
                    , &unit
                  fn (n)
                    hint-fn $ Fn Number (-> Unit) (:features :io)
                    get-args
                    , &unit
              each ([] 1) cb
          :schema $ quote $ Fn Bool (-> Unit)
        'return-unused-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn return-unused-let (flag)
            let
                cb $ if flag
                  fn ()
                    hint-fn $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
                  fn ()
                    hint-fn $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
              , cb
          :schema $ quote $ Fn Bool (-> (Fn (-> Unit) (:features :io)))
        'self-shadowing-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn self-shadowing-let (flag)
            let
                f $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :io)
                  get-args
                  , &unit
              let
                  f $ if flag f (fn () &unit)
                (f)
          :schema $ quote $ Fn Bool (-> Unit)
        'shadowed-pure-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-pure-let ()
            let
                f $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :io)
                  get-args
                  , &unit
              let
                  f $ fn () &unit
                (f)
          :schema $ quote $ Fn (-> Unit)
        'set-rebinds-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-rebinds-io ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              set! cb $ fn ()
                hint-fn $ Fn (-> Unit) (:features :io)
                get-args
                , &unit
              (cb)
          :schema $ quote $ Fn (-> Unit)
        'set-rebinds-unused $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-rebinds-unused ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              set! cb $ fn ()
                hint-fn $ Fn (-> Unit) (:features :io)
                get-args
                , &unit
              , cb
          :schema $ quote $ Fn (-> (Fn (-> Unit) (:features :io)))
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.let-set
"#;
    let _guard = load_test_snapshot(snapshot);
    let call_joined = warning_codes(&compile_def_warnings("demo.let-set", "call-joined-let"));
    assert!(
      call_joined.contains(&STATE_FEATURE_ERROR.to_owned()) && call_joined.contains(&IO_FEATURE_ERROR.to_owned()),
      "calling let-joined callback must charge :state and :io, got {call_joined:?}"
    );
    let pass_joined = warning_codes(&compile_def_warnings("demo.let-set", "pass-joined-let"));
    assert!(
      pass_joined.contains(&STATE_FEATURE_ERROR.to_owned()) && pass_joined.contains(&IO_FEATURE_ERROR.to_owned()),
      "passing let-joined callback to :pass must charge :state and :io, got {pass_joined:?}"
    );
    assert!(
      compile_def_warnings("demo.let-set", "return-unused-let").is_empty(),
      "unused/returned effectful callback must not charge enclosing fn"
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.let-set", "self-shadowing-let")),
      vec![IO_FEATURE_ERROR],
      "self-shadowing let init must read outer f before shadowing"
    );
    assert!(
      compile_def_warnings("demo.let-set", "shadowed-pure-let").is_empty(),
      "pure inner let binding must shadow outer effectful f"
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.let-set", "set-rebinds-io")),
      vec![IO_FEATURE_ERROR],
      "calling callback after set! rebinding must charge :io"
    );
    assert!(
      compile_def_warnings("demo.let-set", "set-rebinds-unused").is_empty(),
      "set! without calling or passing callback must not charge enclosing fn"
    );
  }

  #[test]
  fn set_in_match_arm_inner_let_and_non_tail_do_propagates_without_leaking_shadows() {
    let snapshot = r#"
{}
  :about "|nested set! propagation test"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.nested-set/main!) (:reload-fn 'demo.nested-set/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.nested-set
    %{} 'FileEntry
      :defs $ {}
        'set-in-match-arm $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-in-match-arm (opt)
            let
                cb $ assert-type (fn () &unit) Dynamic
              match opt
                (:some _)
                  calcit.js/set! cb $ fn ()
                    hint-fn $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
                (:none) &unit
              (cb)
          :schema $ quote $ Fn (Option Number) (-> Unit)
        'set-in-inner-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-in-inner-let ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              let ((x 1))
                calcit.js/set! cb $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :io)
                  get-args
                  , &unit
              (cb)
          :schema $ quote $ Fn (-> Unit)
        'set-in-non-tail-do $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-in-non-tail-do ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              each ([] 1) $ do
                calcit.js/set! cb $ fn (n)
                  hint-fn $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
                , cb
          :schema $ quote $ Fn (-> Unit)
        'set-in-non-tail-core-let $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn set-in-non-tail-core-let ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              each ([] 1) $ let ((x 1))
                calcit.js/set! cb $ fn (n)
                  hint-fn $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
                , cb
          :schema $ quote $ Fn (-> Unit)
        'shadowed-set-in-match-stays-pure $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-set-in-match-stays-pure (opt)
            let
                cb $ assert-type (fn () &unit) Dynamic
              match opt
                (:some cb)
                  calcit.js/set! cb $ fn ()
                    hint-fn $ Fn (-> Unit) (:features :io)
                    get-args
                    , &unit
                (:none) &unit
              (cb)
          :schema $ quote $ Fn (Option Dynamic) (-> Unit)
        'shadowed-set-in-inner-let-stays-pure $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn shadowed-set-in-inner-let-stays-pure ()
            let
                cb $ assert-type (fn () &unit) Dynamic
              let
                  cb $ assert-type (fn () &unit) Dynamic
                calcit.js/set! cb $ fn ()
                  hint-fn $ Fn (-> Unit) (:features :io)
                  get-args
                  , &unit
                , &unit
              (cb)
          :schema $ quote $ Fn (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.nested-set
"#;
    let _guard = load_test_snapshot(snapshot);
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.nested-set", "set-in-match-arm")),
      vec![IO_FEATURE_ERROR],
      "calcit.js/set! on outer local inside match arm must charge subsequent call"
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.nested-set", "set-in-inner-let")),
      vec![IO_FEATURE_ERROR],
      "calcit.js/set! on outer local inside inner let must charge subsequent call"
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.nested-set", "set-in-non-tail-do")),
      vec![IO_FEATURE_ERROR],
      "calcit.js/set! in non-tail do statement must charge :pass callback"
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.nested-set", "set-in-non-tail-core-let")),
      vec![IO_FEATURE_ERROR],
      "calcit.js/set! in non-tail let body statement must charge :pass callback"
    );
    assert!(
      compile_def_warnings("demo.nested-set", "shadowed-set-in-match-stays-pure").is_empty(),
      "calcit.js/set! on pattern-shadowed cb inside match arm must not leak to outer cb"
    );
    assert!(
      compile_def_warnings("demo.nested-set", "shadowed-set-in-inner-let-stays-pure").is_empty(),
      "calcit.js/set! on let-shadowed cb inside inner let must not leak to outer cb"
    );
  }

  #[test]
  fn variadic_arg_types_union_and_dynamic_pattern_shadowing_hold() {
    let snapshot = r#"
{}
  :about "|extra edge cases"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.extra/main!) (:reload-fn 'demo.extra/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.extra
    %{} 'FileEntry
      :defs $ {}
        'dynamic-match-shadows-outer-scope $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn dynamic-match-shadows-outer-scope (opt)
            let
                cb $ fn (n)
                  hint-fn $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
              each ([] 1) $ match opt
                (:some cb) cb
                (:none) $ fn (n) &unit
          :schema $ quote $ Fn (Option Dynamic) (-> Unit)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.extra
"#;
    let _guard = load_test_snapshot(snapshot);
    assert!(
      compile_def_warnings("demo.extra", "dynamic-match-shadows-outer-scope").is_empty(),
      "Dynamic pattern binding `cb` must shadow outer `cb` in both let_effects and scope_types"
    );

    let pass_fn = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::from([cirru_edn::EdnTag::from("pass")])),
    })));
    let io_fn_ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::from([cirru_edn::EdnTag::from("io")])),
    })));
    let variadic_sig = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![
        Arc::new(CalcitTypeAnnotation::Number),
        Arc::new(CalcitTypeAnnotation::Variadic(pass_fn)),
      ],
      return_type: Arc::new(CalcitTypeAnnotation::Unit),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };
    let pure_arg = Calcit::Number(0.0);
    let mut checker = Checker {
      ns: "demo.extra",
      def: "main!",
      local_refs: HashSet::new(),
      local_open_callback_slots: HashMap::new(),
      local_callback_effects: HashMap::new(),
      scope_types: super::super::ScopeTypes::new(),
      reported: HashSet::new(),
      dbg_reported: false,
      global_state_reported: false,
      trap_reported: false,
      ambient_io_reported: false,
      only_entry_policies: false,
      failure_report: false,
      advisories: vec![],
      summary: None,
      via_dependency: false,
    };
    let scope = Scope {
      owner: String::from("demo.extra/main!"),
      declared: HashSet::new(),
      top: true,
    };
    let lambda_from_compiled = match crate::program::lookup_compiled_def("demo.extra", "dynamic-match-shadows-outer-scope") {
      Some(def) => {
        fn find_hinted_defn(node: &Calcit) -> Option<Calcit> {
          match node {
            Calcit::List(xs)
              if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) && !lambda_declared_effects(xs).is_empty() =>
            {
              Some(node.clone())
            }
            Calcit::List(xs) => xs.iter().find_map(find_hinted_defn),
            _ => None,
          }
        }
        find_hinted_defn(&def.preprocessed_code).expect("hinted lambda")
      }
      None => unreachable!(),
    };
    let arg_num = Calcit::Number(1.0);
    checker.charge_pass_signature_callbacks(
      Some(&variadic_sig),
      &[],
      &[&arg_num, &pure_arg, &lambda_from_compiled],
      &scope,
      None,
    );
    assert_eq!(warning_codes(&checker.advisories), vec![IO_FEATURE_ERROR]);

    // Verify union of `local_schema_effects` (:io) and `local_callback_effects` (:state)
    // in both `check_local_call` and `collect_callback_effects`.
    let sym: Arc<str> = Arc::from("cb");
    let local = CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym: sym.clone(),
      info: Arc::new(crate::calcit::CalcitSymbolInfo {
        at_ns: Arc::from("demo.extra"),
        at_def: Arc::from("main!"),
      }),
      location: None,
      type_info: io_fn_ty,
    };
    checker.advisories.clear();
    checker.reported.clear();
    checker.local_callback_effects.insert(
      (local.sym.clone(), local.idx),
      vec![(Effect::State, String::from("an inline lambda"))],
    );
    checker.check_local_call(&local, &scope, None);
    let call_codes = warning_codes(&checker.advisories);
    assert!(
      call_codes.contains(&STATE_FEATURE_ERROR.to_owned()) && call_codes.contains(&IO_FEATURE_ERROR.to_owned()),
      "check_local_call must union schema and bound callback effects: {call_codes:?}"
    );
    let mut collected = Vec::new();
    checker.collect_callback_effects(
      &Calcit::Local(local),
      &checker.local_callback_effects,
      &checker.scope_types,
      &mut collected,
    );
    let collected_effects: HashSet<Effect> = collected.into_iter().map(|(e, _)| e).collect();
    assert_eq!(collected_effects, HashSet::from([Effect::State, Effect::Io]));
  }

  #[test]
  fn global_state_policy_checks_defref_untyped_defn_top_level_def_and_allows_local_ref() {
    let _guard = load_test_snapshot(
      r#"{} (:package |demo)
  :entries $ {}
    :default $ {} (:mode :native) (:init-fn |demo.stateless/read-typed) (:reload-fn |demo.stateless/read-typed)
  :files $ {}
    |demo.stateless $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.stateless
      :defs $ {}
        |*counter $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Ref Number
          :code $ quote $ defref *counter 0
        |read-typed $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number) (:features :state)
          :code $ quote $ defn read-typed () (deref *counter)
        |write-untyped $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn write-untyped () (reset! *counter 1)
        |snapshot-val $ %{} :CodeEntry (:doc |)
          :code $ quote $ def snapshot-val (deref *counter)
        |id-macro $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Macro (-> (Expr Number))
          :code $ quote $ defmacro id-macro () (generate-id!) 1
        |local-only $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn local-only ()
            let
                r $ ref 1
              reset! r 2
              deref r
"#,
    );

    // Default (`:allow`): no global-state diagnostics.
    program::configure_entry_feature_policy(&HashMap::new());
    assert!(compile_def_warnings("demo.stateless", "*counter").is_empty());
    assert!(compile_def_warnings("demo.stateless", "read-typed").is_empty());
    assert!(compile_def_warnings("demo.stateless", "write-untyped").is_empty());
    assert!(compile_def_warnings("demo.stateless", "snapshot-val").is_empty());
    assert!(compile_def_warnings("demo.stateless", "local-only").is_empty());

    // `:warn` -> W_GLOBAL_STATE_POLICY (non-blocking) for top-level defref, typed/untyped defn, and top-level def; local ref stays allowed.
    program::configure_entry_feature_policy(&HashMap::from([(GLOBAL_STATE_POLICY.to_owned(), FeaturePolicy::Warn)]));
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.stateless", "*counter")),
      vec![GLOBAL_STATE_WARNING]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.stateless", "read-typed")),
      vec![GLOBAL_STATE_WARNING]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.stateless", "write-untyped")),
      vec![GLOBAL_STATE_WARNING]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.stateless", "snapshot-val")),
      vec![GLOBAL_STATE_WARNING]
    );
    assert!(compile_def_warnings("demo.stateless", "local-only").is_empty());

    // `:error` -> E_GLOBAL_STATE_POLICY (blocking) for all global-state forms; local ref stays allowed.
    program::configure_entry_feature_policy(&HashMap::from([(GLOBAL_STATE_POLICY.to_owned(), FeaturePolicy::Error)]));
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.stateless", "*counter")),
      vec![GLOBAL_STATE_ERROR]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.stateless", "read-typed")),
      vec![GLOBAL_STATE_ERROR]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.stateless", "write-untyped")),
      vec![GLOBAL_STATE_ERROR]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.stateless", "snapshot-val")),
      vec![GLOBAL_STATE_ERROR]
    );
    assert!(compile_def_warnings("demo.stateless", "id-macro").is_empty());
    assert!(compile_def_warnings("demo.stateless", "local-only").is_empty());

    program::configure_entry_feature_policy(&HashMap::new());
  }

  #[test]
  fn effect_polymorphic_collection_callbacks_propagate_and_preserve_types() {
    let snapshot = r#"
{}
  :about "|effect-polymorphic collection callbacks (#3179 item 4)"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.poly/main!) (:reload-fn 'demo.poly/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.poly
    %{} 'FileEntry
      :defs $ {}
        '*counter $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defref *counter 0
          :schema $ quote $ Ref Number
        'my-fold $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn my-fold (xs init f)
            foldl xs init f
          :schema $ quote $ Fn (List T) U (Fn U T (-> U) (:features :pass)) (-> U) (:generics T U)
        'my-map-rows $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn my-map-rows (matrix f)
            map matrix $ fn (row)
              map-indexed row f
          :schema $ quote $ Fn (List (List T)) (Fn Number T (-> U) (:features :pass)) (-> (List (List U))) (:generics T U)
        'permitted-io-collections $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn permitted-io-collections (xs)
            let
                a $ map xs $ fn (x)
                  hint-fn $ Fn Number (-> Number) (:features :io)
                  get-args
                  + x 1
                b $ map-indexed xs $ fn (i x)
                  hint-fn $ Fn Number Number (-> Number) (:features :io)
                  get-args
                  + i x
                c $ filter xs $ fn (x)
                  hint-fn $ Fn Number (-> Bool) (:features :io)
                  get-args
                  > x 0
                d $ foldl xs 0 $ fn (acc x)
                  hint-fn $ Fn Number Number (-> Number) (:features :io)
                  get-args
                  + acc x
                e $ my-fold xs 0 $ fn (acc x)
                  hint-fn $ Fn Number Number (-> Number) (:features :io)
                  get-args
                  + acc x
                _ $ each xs $ fn (x)
                  hint-fn $ Fn Number (-> Unit) (:features :io)
                  get-args
                  , &unit
                nested $ map ([] xs) $ fn (row)
                  map-indexed row $ fn (i x)
                    hint-fn $ Fn Number Number (-> Number) (:features :io)
                    get-args
                    + i x
              + (count a) (count b) (count c) d e (count nested)
          :schema $ quote $ Fn (List Number) (-> Number) (:features :io)
        'permitted-state-collections $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn permitted-state-collections (xs)
            let
                a $ map-indexed xs $ fn (i x)
                  hint-fn $ Fn Number Number (-> Number) (:features :state)
                  reset! *counter (+ (deref *counter) x)
                  + i x
                b $ foldl xs 0 $ fn (acc x)
                  hint-fn $ Fn Number Number (-> Number) (:features :state)
                  reset! *counter (+ (deref *counter) 1)
                  + acc x
                nested $ my-map-rows ([] xs) $ fn (i x)
                  hint-fn $ Fn Number Number (-> Number) (:features :state)
                  reset! *counter (+ (deref *counter) i)
                  + i x
              + (count a) b (count nested)
          :schema $ quote $ Fn (List Number) (-> Number) (:features :state)
        'pure-map-indexed-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-map-indexed-io (xs)
            map-indexed xs $ fn (i x)
              hint-fn $ Fn Number Number (-> Number) (:features :io)
              get-args
              + i x
          :schema $ quote $ Fn (List Number) (-> (List Number))
        'pure-foldl-state $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-foldl-state (xs)
            foldl xs 0 $ fn (acc x)
              hint-fn $ Fn Number Number (-> Number) (:features :state)
              reset! *counter (+ (deref *counter) x)
              + acc x
          :schema $ quote $ Fn (List Number) (-> Number)
        'pure-nested-hof-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-nested-hof-io (matrix)
            map matrix $ fn (row)
              map-indexed row $ fn (i x)
                hint-fn $ Fn Number Number (-> Number) (:features :io)
                get-args
                + i x
          :schema $ quote $ Fn (List (List Number)) (-> (List (List Number)))
        'pure-user-wrapper-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-user-wrapper-io (matrix)
            my-map-rows matrix $ fn (i x)
              hint-fn $ Fn Number Number (-> Number) (:features :io)
              get-args
              + i x
          :schema $ quote $ Fn (List (List Number)) (-> (List (List Number)))
        'pure-try-handler-io $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-try-handler-io ()
            try 1 $ fn (err)
              hint-fn $ Fn String (-> Number) (:features :io)
              get-args
              , 0
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.poly
"#;
    let _guard = load_test_snapshot(snapshot);
    program::configure_entry_feature_policy(&HashMap::new());

    // Positive: callers permitting :io / :state pass cleanly and preserve concrete foldl return types.
    assert!(
      compile_def_warnings("demo.poly", "permitted-io-collections").is_empty(),
      "effect-permitting :io caller should accept :io callbacks in map/map-indexed/filter/foldl/each/nested HOFs"
    );
    assert!(
      compile_def_warnings("demo.poly", "permitted-state-collections").is_empty(),
      "effect-permitting :state caller should accept :state callbacks in map-indexed/foldl/user :pass wrappers"
    );

    // Negative: pure callers MUST still fail with the exact undeclared-effect error.
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.poly", "pure-map-indexed-io")),
      vec![IO_FEATURE_ERROR]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.poly", "pure-foldl-state")),
      vec![STATE_FEATURE_ERROR]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.poly", "pure-nested-hof-io")),
      vec![IO_FEATURE_ERROR]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.poly", "pure-user-wrapper-io")),
      vec![IO_FEATURE_ERROR]
    );
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.poly", "pure-try-handler-io")),
      vec![IO_FEATURE_ERROR]
    );

    // Negative under restricted :global-state policy: even a :state caller is blocked when :global-state is :error.
    program::configure_entry_feature_policy(&HashMap::from([(GLOBAL_STATE_POLICY.to_owned(), FeaturePolicy::Error)]));
    assert_eq!(
      warning_codes(&compile_def_warnings("demo.poly", "permitted-state-collections")),
      vec![GLOBAL_STATE_ERROR]
    );
    program::configure_entry_feature_policy(&HashMap::new());
  }

  #[test]
  fn js_ffi_collection_callbacks_inherit_lexical_capability_and_reject_unauthorized_callers() {
    let snapshot = r#"
{}
  :about "|js-ffi collection callbacks (#3179 item 4)"
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.js-poly/main!) (:reload-fn 'demo.js-poly/main!) (:mode :js) (:modules $ [])
      :feature-policy $ {} (:js-ffi :error)
  :files $ {} $ 'demo.js-poly
    %{} 'FileEntry
      :defs $ {}
        'MyHost $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :ffi $ {} (:backend :js) (:kind :external-object)
          :code $ quote $ deftrait MyHost
            .x $ Fn MyHost (-> Number)
          :schema $ quote Trait
        'allowed-inline-defn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn allowed-inline-defn (xs)
            map-indexed xs $ defn %step (idx item)
              try-js-cast item MyHost
              , idx
          :schema $ quote $ Fn (List JsObject) (-> (List Number)) (:features :js-ffi)
        'allowed-fn-callback $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn allowed-fn-callback (xs)
            map-indexed xs $ fn (idx item)
              try-js-cast item MyHost
              , idx
          :schema $ quote $ Fn (List JsObject) (-> (List Number)) (:features :js-ffi)
        'rejected-pure-inline-defn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn rejected-pure-inline-defn (xs)
            map-indexed xs $ defn %step (idx item)
              try-js-cast item MyHost
              , idx
          :schema $ quote $ Fn (List JsObject) (-> (List Number))
        'rejected-pure-fn-callback $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn rejected-pure-fn-callback (xs)
            map-indexed xs $ fn (idx item)
              try-js-cast item MyHost
              , idx
          :schema $ quote $ Fn (List JsObject) (-> (List Number))
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.js-poly
"#;
    let _guard = load_test_snapshot(snapshot);
    struct TargetAndPolicyGuard(Option<crate::snapshot::SnapshotTarget>);
    impl Drop for TargetAndPolicyGuard {
      fn drop(&mut self) {
        program::configure_entry_feature_policy(&HashMap::new());
        program::configure_entry_target(self.0);
      }
    }
    let _restore = TargetAndPolicyGuard(None);
    program::configure_entry_target(Some(crate::snapshot::SnapshotTarget::Browser));
    program::configure_entry_feature_policy(&HashMap::from([("js-ffi".to_owned(), FeaturePolicy::Error)]));

    let compile_result = |def: &str| {
      let warnings = RefCell::new(vec![]);
      let stack = CallStackList::default();
      super::super::ensure_ns_def_compiled("demo.js-poly", def, &warnings, &stack)
    };

    assert!(
      compile_result("allowed-inline-defn").is_ok(),
      "inline defn callback inside :js-ffi caller must inherit lexical :js-ffi capability"
    );
    assert!(
      compile_result("allowed-fn-callback").is_ok(),
      "fn callback inside :js-ffi caller must inherit lexical :js-ffi capability"
    );
    let pure_defn_err = compile_result("rejected-pure-inline-defn").expect_err("pure caller with inline defn js-ffi must fail");
    assert_eq!(pure_defn_err.code.as_deref(), Some("E_JS_FFI_FEATURE_REQUIRED"));
    let pure_fn_err = compile_result("rejected-pure-fn-callback").expect_err("pure caller with fn js-ffi must fail");
    assert_eq!(pure_fn_err.code.as_deref(), Some("E_JS_FFI_FEATURE_REQUIRED"));
  }

  #[test]
  fn trap_policy_checks_raise_unwrap_raw_index_and_allows_total_functions() {
    let snapshot = r#"
{}
  :package |demo
  :entries $ {} $ :default
    {} (:init-fn 'demo.trap/main!) (:reload-fn 'demo.trap/main!) (:mode :native) (:modules $ [])
  :files $ {} $ 'demo.trap
    %{} 'FileEntry
      :defs $ {}
        'uses-raise $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-raise (x)
            if (< x 0) (raise |negative) x
          :schema $ quote $ Fn Number (-> Number)
        'uses-unreachable $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-unreachable (x)
            if (= x 0) (unreachable! |zero) x
          :schema $ quote $ Fn Number (-> Number)
        'uses-option-unwrap $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-option-unwrap (opt)
            opt .unwrap
          :schema $ quote $ Fn (Option Number) (-> Number)
        'uses-result-unwrap $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-result-unwrap (res)
            res .unwrap
          :schema $ quote $ Fn (Result Number String) (-> Number)
        'uses-raw-list-nth $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-raw-list-nth (xs)
            &list:nth xs 0
          :schema $ quote $ Fn (List Number) (-> Number)
        'wasm-export-raise $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defwasm-export wasm-export-raise (x)
            if (< x 0) (raise |bad) x
          :schema $ quote $ Fn Number (-> Number)
        'total-safe-fn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn total-safe-fn (opt xs)
            let
                a $ opt .unwrap-or 0
                b $ match (xs .get 0)
                  (:some n) n
                  (:none) 0
              + a b
          :schema $ quote $ Fn (Option Number) (List Number) (-> Number)
        'compile-time-macro $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defmacro compile-time-macro (x)
            if (list? x) x (raise |expected-list)
          :schema $ quote $ Macro Syntax (-> (Expr Number))
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.trap
"#;
    let _guard = load_test_snapshot(snapshot);

    let trap_defs = [
      "uses-raise",
      "uses-unreachable",
      "uses-option-unwrap",
      "uses-result-unwrap",
      "uses-raw-list-nth",
      "wasm-export-raise",
    ];
    let safe_defs = ["total-safe-fn", "compile-time-macro", "main!"];

    let collect_codes = |policy: FeaturePolicy, def: &str| -> Vec<String> {
      program::configure_entry_feature_policy(&HashMap::from([(TRAP_POLICY.to_owned(), policy)]));
      let warnings = compile_def_warnings("demo.trap", def);
      program::configure_entry_feature_policy(&HashMap::new());
      warnings.into_iter().filter_map(|w| w.code().map(str::to_owned)).collect()
    };

    // Default (`:allow`): no trap diagnostics.
    for def in trap_defs.iter().chain(safe_defs.iter()) {
      assert!(
        collect_codes(FeaturePolicy::Allow, def).is_empty(),
        "expected no trap diagnostics under :allow for {def}"
      );
    }

    // `:warn` -> TRAP_POLICY_WARNING (non-blocking) for trap defs, empty for safe defs.
    for def in trap_defs {
      let codes = collect_codes(FeaturePolicy::Warn, def);
      assert_eq!(codes, vec![TRAP_POLICY_WARNING.to_owned()], "expected warning for {def}");
      assert!(!is_blocking_code(TRAP_POLICY_WARNING));
    }
    for def in safe_defs {
      assert!(
        collect_codes(FeaturePolicy::Warn, def).is_empty(),
        "expected no warning under :warn for safe def {def}"
      );
    }

    // `:error` -> TRAP_POLICY_ERROR (blocking) for trap defs, empty for safe defs.
    for def in trap_defs {
      let codes = collect_codes(FeaturePolicy::Error, def);
      assert_eq!(codes, vec![TRAP_POLICY_ERROR.to_owned()], "expected error for {def}");
      assert!(is_blocking_code(TRAP_POLICY_ERROR));
    }
    for def in safe_defs {
      assert!(
        collect_codes(FeaturePolicy::Error, def).is_empty(),
        "expected no error under :error for safe def {def}"
      );
    }
  }

  #[test]
  fn ambient_io_policy_blocks_core_host_io_and_allows_capability_imports() {
    if !crate::builtins::is_registered_proc("println") {
      crate::builtins::register_import_proc("println", |_args, _call_stack| Ok(Calcit::Nil));
    }
    let snapshot = r#"
{}
  :package |demo
  :entries $ {}
    :default $ {}
      :description |
      :init-fn 'demo.ambient/main!
      :mode :native
      :reload-fn 'demo.ambient/main!
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    'demo.ambient $ %{} 'FileEntry
      :defs $ {}
        'host-log $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defwasm-import host-log (ctx msg) |wasi:logging/logging |log
          :schema $ quote $ Fn String String (-> Unit) (:features :io)
        'uses-capability-import $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-capability-import (msg)
            host-log |app msg
          :schema $ quote $ Fn String (-> Unit) (:features :io)
        'uses-println $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-println (msg)
            println msg
          :schema $ quote $ Fn String (-> Unit) (:features :io)
        'uses-get-env $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-get-env (k)
            get-env k |fallback
          :schema $ quote $ Fn String (-> String) (:features :io)
        'uses-unix-time $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-unix-time ()
            unix-time-ms
          :schema $ quote $ Fn (-> Number) (:features :io)
        'uses-fspath-read $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn uses-fspath-read (p)
            let
                path $ FsPath :value p
              .read-text path
          :schema $ quote $ Fn String (-> (Result String String)) (:features :io)
        'wasm-export-println $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defwasm-export wasm-export-println (msg)
            println msg
          :schema $ quote $ Fn String (-> Unit)
        'pure-fn $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn pure-fn (x)
            + x 1
          :schema $ quote $ Fn Number (-> Number)
        'main! $ %{} 'CodeEntry (:doc |) (:examples $ [])
          :code $ quote $ defn main! () &unit
          :schema $ quote $ Fn (-> Unit)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns demo.ambient
"#;
    let _guard = load_test_snapshot(snapshot);

    let ambient_defs = [
      "uses-println",
      "uses-get-env",
      "uses-unix-time",
      "uses-fspath-read",
      "wasm-export-println",
    ];
    let allowed_defs = ["host-log", "uses-capability-import", "pure-fn", "main!"];

    let collect_codes = |policy: FeaturePolicy, def: &str| -> Vec<String> {
      program::configure_entry_feature_policy(&HashMap::from([(AMBIENT_IO_POLICY.to_owned(), policy)]));
      let warnings = compile_def_warnings("demo.ambient", def);
      program::configure_entry_feature_policy(&HashMap::new());
      warnings.into_iter().filter_map(|w| w.code().map(str::to_owned)).collect()
    };

    // Default (`:allow`): no ambient-io diagnostics.
    for def in ambient_defs.iter().chain(allowed_defs.iter()) {
      assert!(
        collect_codes(FeaturePolicy::Allow, def).is_empty(),
        "expected no ambient-io diagnostics under :allow for {def}"
      );
    }

    // `:warn` -> AMBIENT_IO_POLICY_WARNING (non-blocking) for ambient IO defs, empty for capability/pure defs.
    for def in ambient_defs {
      let codes = collect_codes(FeaturePolicy::Warn, def);
      assert_eq!(codes, vec![AMBIENT_IO_POLICY_WARNING.to_owned()], "expected warning for {def}");
      assert!(!is_blocking_code(AMBIENT_IO_POLICY_WARNING));
    }
    for def in allowed_defs {
      assert!(
        collect_codes(FeaturePolicy::Warn, def).is_empty(),
        "expected no warning under :warn for capability/pure def {def}"
      );
    }

    // `:error` -> AMBIENT_IO_POLICY_ERROR (blocking) for ambient IO defs, empty for capability/pure defs.
    for def in ambient_defs {
      let codes = collect_codes(FeaturePolicy::Error, def);
      assert_eq!(codes, vec![AMBIENT_IO_POLICY_ERROR.to_owned()], "expected error for {def}");
      assert!(is_blocking_code(AMBIENT_IO_POLICY_ERROR));
    }
    for def in allowed_defs {
      assert!(
        collect_codes(FeaturePolicy::Error, def).is_empty(),
        "expected no error under :error for capability/pure def {def}"
      );
    }
  }
}
