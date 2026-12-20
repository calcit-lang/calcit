//! Unified thread-local session state for preprocessing.
//!
//! Consolidates preprocess-scoped flags, lexical scopes, flow-evidence
//! trackers, audit traces, and thread-local caches under a single
//! `thread_local!` root ([`PREPROCESS_SESSION`]). Each logical sub-state holds
//! independent `Cell`/`RefCell` slots so nested or recursive `preprocess_expr`
//! frames can borrow disjoint sub-states concurrently without re-entrancy
//! borrow panics, while still providing a single checkpoint/rollback and
//! test-reset boundary.

use std::{
  cell::{Cell, RefCell},
  collections::{HashMap, HashSet},
  sync::Arc,
};

use cirru_edn::EdnTag;

use crate::calcit;

use super::{
  audit_tracing::{IsolatedJsFfiScopeConfig, ProofErrorCollector, ResolvedSourceUsage, SourceExpressionTrace},
  broad_type_evidence, condition_evidence, explicit_open, lexical_scopes, migration_checks, post_lowering, proof_provenance,
  source_replay, source_traits, special_forms, tail_context,
};

/// Audit, tracing, and proof-policy flags and collectors.
pub(super) struct AuditState {
  pub(super) contextual_generic_typing: Cell<bool>,
  pub(super) require_assertion_proof: Cell<bool>,
  /// Set by the default preflight proof: dependencies outside the project
  /// (core and modules) compile ordinarily, since a user cannot fix them.
  pub(super) proof_project_only: Cell<bool>,
  /// Active during `run_default_proof_pass`: when a single definition's proof
  /// pass takes a type-inference branch that differs from ordinary compilation,
  /// `ensure_ns_def_compiled` immediately re-compiles only that definition in
  /// ordinary mode so the cached AST and ordinary checks stay exact without
  /// rolling back the entire program.
  pub(super) single_pass_proof_mode: Cell<bool>,
  /// Per-definition flag set when proof-mode inference took a branch
  /// (`unsafe-coerce` or unannotated/Dynamic callee return recovery) that
  /// differs from ordinary compilation. Saved/restored per definition frame.
  pub(super) audit_current_def_diverged: Cell<bool>,
  /// Dependencies already re-proved within the current outer assertion audit.
  /// Reset with the compiled-program checkpoint so no audit result outlives it.
  pub(super) audit_proven_defs: RefCell<HashSet<(Arc<str>, Arc<str>)>>,
  pub(super) resolved_source_usage_trace: RefCell<Option<Vec<ResolvedSourceUsage>>>,
  pub(super) source_expression_trace: RefCell<Option<SourceExpressionTrace>>,
  /// Proof-only errors recovered during an opted-in assertion audit. `None`
  /// keeps the default fail-fast behavior.
  pub(super) proof_error_collector: RefCell<Option<ProofErrorCollector>>,
  /// Records every non-core `ns/def` entered during `ensure_ns_def_preprocessed` (#3260).
  pub(super) visited_defs_trace: RefCell<Option<HashSet<String>>>,
  /// Scoped configuration for checking unreachable `:features :js-ffi` definitions on demand (#3260).
  pub(super) isolated_js_ffi_scope: RefCell<Option<IsolatedJsFfiScopeConfig>>,
  /// The function and slot prefix whose parameters the current call fills.
  pub(super) broad_type_call_owner: RefCell<Option<broad_type_evidence::SlotKey>>,
  /// Suppresses redundant `hint-fn` recording during speculative replays.
  pub(super) redundant_hint_suppressed: Cell<bool>,
  #[cfg(test)]
  pub(super) test_deny_migration_warnings: Cell<bool>,
  #[cfg(test)]
  pub(super) test_strict_types: Cell<bool>,
  #[cfg(test)]
  pub(super) test_project_namespaces: RefCell<HashSet<Arc<str>>>,
}

#[derive(Default)]
struct AuditSnapshot {
  contextual_generic_typing: bool,
  require_assertion_proof: bool,
  proof_project_only: bool,
  single_pass_proof_mode: bool,
  audit_current_def_diverged: bool,
  audit_proven_defs: HashSet<(Arc<str>, Arc<str>)>,
  resolved_source_usage_trace: Option<Vec<ResolvedSourceUsage>>,
  source_expression_trace: Option<SourceExpressionTrace>,
  proof_error_collector: Option<ProofErrorCollector>,
  visited_defs_trace: Option<HashSet<String>>,
  isolated_js_ffi_scope: Option<IsolatedJsFfiScopeConfig>,
  broad_type_call_owner: Option<broad_type_evidence::SlotKey>,
  redundant_hint_suppressed: bool,
  #[cfg(test)]
  test_deny_migration_warnings: bool,
  #[cfg(test)]
  test_strict_types: bool,
  #[cfg(test)]
  test_project_namespaces: HashSet<Arc<str>>,
}

impl AuditState {
  fn new() -> Self {
    Self {
      contextual_generic_typing: Cell::new(false),
      require_assertion_proof: Cell::new(false),
      proof_project_only: Cell::new(false),
      single_pass_proof_mode: Cell::new(false),
      audit_current_def_diverged: Cell::new(false),
      audit_proven_defs: RefCell::new(HashSet::new()),
      resolved_source_usage_trace: RefCell::new(None),
      source_expression_trace: RefCell::new(None),
      proof_error_collector: RefCell::new(None),
      visited_defs_trace: RefCell::new(None),
      isolated_js_ffi_scope: RefCell::new(None),
      broad_type_call_owner: RefCell::new(None),
      redundant_hint_suppressed: Cell::new(false),
      #[cfg(test)]
      test_deny_migration_warnings: Cell::new(false),
      #[cfg(test)]
      test_strict_types: Cell::new(false),
      #[cfg(test)]
      test_project_namespaces: RefCell::new(HashSet::new()),
    }
  }

  fn snapshot(&self) -> AuditSnapshot {
    AuditSnapshot {
      contextual_generic_typing: self.contextual_generic_typing.get(),
      require_assertion_proof: self.require_assertion_proof.get(),
      proof_project_only: self.proof_project_only.get(),
      single_pass_proof_mode: self.single_pass_proof_mode.get(),
      audit_current_def_diverged: self.audit_current_def_diverged.get(),
      audit_proven_defs: self.audit_proven_defs.borrow().clone(),
      resolved_source_usage_trace: self.resolved_source_usage_trace.borrow().clone(),
      source_expression_trace: self.source_expression_trace.borrow().clone(),
      proof_error_collector: self.proof_error_collector.borrow().clone(),
      visited_defs_trace: self.visited_defs_trace.borrow().clone(),
      isolated_js_ffi_scope: self.isolated_js_ffi_scope.borrow().clone(),
      broad_type_call_owner: self.broad_type_call_owner.borrow().clone(),
      redundant_hint_suppressed: self.redundant_hint_suppressed.get(),
      #[cfg(test)]
      test_deny_migration_warnings: self.test_deny_migration_warnings.get(),
      #[cfg(test)]
      test_strict_types: self.test_strict_types.get(),
      #[cfg(test)]
      test_project_namespaces: self.test_project_namespaces.borrow().clone(),
    }
  }

  fn restore(&self, snap: AuditSnapshot) {
    self.contextual_generic_typing.set(snap.contextual_generic_typing);
    self.require_assertion_proof.set(snap.require_assertion_proof);
    self.proof_project_only.set(snap.proof_project_only);
    self.single_pass_proof_mode.set(snap.single_pass_proof_mode);
    self.audit_current_def_diverged.set(snap.audit_current_def_diverged);
    *self.audit_proven_defs.borrow_mut() = snap.audit_proven_defs;
    *self.resolved_source_usage_trace.borrow_mut() = snap.resolved_source_usage_trace;
    *self.source_expression_trace.borrow_mut() = snap.source_expression_trace;
    *self.proof_error_collector.borrow_mut() = snap.proof_error_collector;
    *self.visited_defs_trace.borrow_mut() = snap.visited_defs_trace;
    *self.isolated_js_ffi_scope.borrow_mut() = snap.isolated_js_ffi_scope;
    *self.broad_type_call_owner.borrow_mut() = snap.broad_type_call_owner;
    self.redundant_hint_suppressed.set(snap.redundant_hint_suppressed);
    #[cfg(test)]
    {
      self.test_deny_migration_warnings.set(snap.test_deny_migration_warnings);
      self.test_strict_types.set(snap.test_strict_types);
      *self.test_project_namespaces.borrow_mut() = snap.test_project_namespaces;
    }
  }
}

/// Active lowering mode flags, recursion guards, and deferred lambda stacks.
pub(super) struct LoweringFlags {
  pub(super) preprocess_compile_guard: RefCell<HashSet<(Arc<str>, Arc<str>)>>,
  pub(super) preprocess_depth: Cell<usize>,
  /// Active while verifying a function body against an individual `:cases` clause.
  pub(super) in_case_body_verification: Cell<bool>,
  /// Set while a compiler-generated specialization is preprocessed.
  pub(super) in_generated_specialization: Cell<bool>,
  /// Set while `recheck_let_lambda_call` re-preprocesses an already-checked lambda body (#1655).
  pub(super) in_let_lambda_recheck: Cell<bool>,
  /// Nesting depth for strict Perceus `RefSafe` cycle-freedom checks.
  pub(super) perceus_ref_safe_depth: Cell<usize>,
  /// Lambdas whose bodies are being re-checked, preventing self-recursion.
  pub(super) rechecking_let_lambdas: RefCell<Vec<usize>>,
  /// `&let`-bound lambda literals deferred to their single use (#2637).
  pub(super) deferred_let_lambdas: RefCell<Vec<special_forms::DeferredLetLambda>>,
  /// Active `defimpl` method signature context.
  pub(super) defimpl_method_context: RefCell<Option<Arc<migration_checks::DefimplMethodContext>>>,
}

#[derive(Default)]
struct LoweringFlagsSnapshot {
  preprocess_compile_guard: HashSet<(Arc<str>, Arc<str>)>,
  preprocess_depth: usize,
  in_case_body_verification: bool,
  in_generated_specialization: bool,
  in_let_lambda_recheck: bool,
  perceus_ref_safe_depth: usize,
  rechecking_let_lambdas: Vec<usize>,
  deferred_let_lambdas: Vec<special_forms::DeferredLetLambda>,
  defimpl_method_context: Option<Arc<migration_checks::DefimplMethodContext>>,
}

impl LoweringFlags {
  fn new() -> Self {
    Self {
      preprocess_compile_guard: RefCell::new(HashSet::new()),
      preprocess_depth: Cell::new(0),
      in_case_body_verification: Cell::new(false),
      in_generated_specialization: Cell::new(false),
      in_let_lambda_recheck: Cell::new(false),
      perceus_ref_safe_depth: Cell::new(0),
      rechecking_let_lambdas: RefCell::new(Vec::new()),
      deferred_let_lambdas: RefCell::new(Vec::new()),
      defimpl_method_context: RefCell::new(None),
    }
  }

  fn snapshot(&self) -> LoweringFlagsSnapshot {
    LoweringFlagsSnapshot {
      preprocess_compile_guard: self.preprocess_compile_guard.borrow().clone(),
      preprocess_depth: self.preprocess_depth.get(),
      in_case_body_verification: self.in_case_body_verification.get(),
      in_generated_specialization: self.in_generated_specialization.get(),
      in_let_lambda_recheck: self.in_let_lambda_recheck.get(),
      perceus_ref_safe_depth: self.perceus_ref_safe_depth.get(),
      rechecking_let_lambdas: self.rechecking_let_lambdas.borrow().clone(),
      deferred_let_lambdas: self.deferred_let_lambdas.borrow().clone(),
      defimpl_method_context: self.defimpl_method_context.borrow().clone(),
    }
  }

  fn restore(&self, snap: LoweringFlagsSnapshot) {
    *self.preprocess_compile_guard.borrow_mut() = snap.preprocess_compile_guard;
    self.preprocess_depth.set(snap.preprocess_depth);
    self.in_case_body_verification.set(snap.in_case_body_verification);
    self.in_generated_specialization.set(snap.in_generated_specialization);
    self.in_let_lambda_recheck.set(snap.in_let_lambda_recheck);
    self.perceus_ref_safe_depth.set(snap.perceus_ref_safe_depth);
    *self.rechecking_let_lambdas.borrow_mut() = snap.rechecking_let_lambdas;
    *self.deferred_let_lambdas.borrow_mut() = snap.deferred_let_lambdas;
    *self.defimpl_method_context.borrow_mut() = snap.defimpl_method_context;
  }
}

/// Depth-addressed expected type context for bidirectional typing.
pub(super) struct TailState {
  pub(super) depth: Cell<usize>,
  pub(super) expected: RefCell<Option<(usize, tail_context::Expected)>>,
}

#[derive(Default)]
struct TailSnapshot {
  depth: usize,
  expected: Option<(usize, tail_context::Expected)>,
}

impl TailState {
  fn new() -> Self {
    Self {
      depth: Cell::new(0),
      expected: RefCell::new(None),
    }
  }

  fn snapshot(&self) -> TailSnapshot {
    TailSnapshot {
      depth: self.depth.get(),
      expected: self.expected.borrow().clone(),
    }
  }

  fn restore(&self, snap: TailSnapshot) {
    self.depth.set(snap.depth);
    *self.expected.borrow_mut() = snap.expected;
  }
}

/// Lexical capability, host-boundary, and assignment-target tracking.
pub(super) struct LexicalScopeState {
  /// Lexical capability permissions of the current function being preprocessed.
  pub(super) current_fn_features: RefCell<Option<Arc<HashSet<EdnTag>>>>,
  /// Lexical `(:open ...)` boundary reason of the current function being preprocessed.
  pub(super) current_fn_open_reason: RefCell<Option<calcit::FnOpenReason>>,
  /// Source expressions in tail position of a function whose declared result is `JsNullish`.
  pub(super) host_nullish_return_forms: RefCell<HashSet<usize>>,
  /// One entry per form being preprocessed, innermost last.
  pub(super) host_sink_frames: RefCell<Vec<lexical_scopes::HostSinkFrameState>>,
  /// Local names this definition may reassign with `set!`.
  pub(super) assignable_locals: RefCell<Option<HashSet<Arc<str>>>>,
}

#[derive(Default)]
struct LexicalScopeSnapshot {
  current_fn_features: Option<Arc<HashSet<EdnTag>>>,
  current_fn_open_reason: Option<calcit::FnOpenReason>,
  host_nullish_return_forms: HashSet<usize>,
  host_sink_frames: Vec<lexical_scopes::HostSinkFrameState>,
  assignable_locals: Option<HashSet<Arc<str>>>,
}

impl LexicalScopeState {
  fn new() -> Self {
    Self {
      current_fn_features: RefCell::new(None),
      current_fn_open_reason: RefCell::new(None),
      host_nullish_return_forms: RefCell::new(HashSet::new()),
      host_sink_frames: RefCell::new(Vec::new()),
      assignable_locals: RefCell::new(None),
    }
  }

  fn snapshot(&self) -> LexicalScopeSnapshot {
    LexicalScopeSnapshot {
      current_fn_features: self.current_fn_features.borrow().clone(),
      current_fn_open_reason: *self.current_fn_open_reason.borrow(),
      host_nullish_return_forms: self.host_nullish_return_forms.borrow().clone(),
      host_sink_frames: self.host_sink_frames.borrow().clone(),
      assignable_locals: self.assignable_locals.borrow().clone(),
    }
  }

  fn restore(&self, snap: LexicalScopeSnapshot) {
    *self.current_fn_features.borrow_mut() = snap.current_fn_features;
    *self.current_fn_open_reason.borrow_mut() = snap.current_fn_open_reason;
    *self.host_nullish_return_forms.borrow_mut() = snap.host_nullish_return_forms;
    *self.host_sink_frames.borrow_mut() = snap.host_sink_frames;
    *self.assignable_locals.borrow_mut() = snap.assignable_locals;
  }
}

/// Binding contracts, proof provenance, post-lowering evidence, and source replay state.
pub(super) struct FlowEvidenceState {
  pub(super) proof_provenance_bindings: RefCell<HashMap<proof_provenance::BindingKey, proof_provenance::Evidence>>,
  pub(super) explicit_open_locals: RefCell<HashMap<explicit_open::BindingKey, explicit_open::LocalContract>>,
  pub(super) post_lowering_frames: RefCell<Vec<Vec<post_lowering::RewriteEvidence>>>,
  pub(super) source_replay_active: RefCell<Option<source_replay::Active>>,
}

#[derive(Default)]
struct FlowEvidenceSnapshot {
  proof_provenance_bindings: HashMap<proof_provenance::BindingKey, proof_provenance::Evidence>,
  explicit_open_locals: HashMap<explicit_open::BindingKey, explicit_open::LocalContract>,
  post_lowering_frames: Vec<Vec<post_lowering::RewriteEvidence>>,
  source_replay_active: Option<source_replay::Active>,
}

impl FlowEvidenceState {
  fn new() -> Self {
    Self {
      proof_provenance_bindings: RefCell::new(HashMap::new()),
      explicit_open_locals: RefCell::new(HashMap::new()),
      post_lowering_frames: RefCell::new(Vec::new()),
      source_replay_active: RefCell::new(None),
    }
  }

  fn snapshot(&self) -> FlowEvidenceSnapshot {
    FlowEvidenceSnapshot {
      proof_provenance_bindings: self.proof_provenance_bindings.borrow().clone(),
      explicit_open_locals: self.explicit_open_locals.borrow().clone(),
      post_lowering_frames: self.post_lowering_frames.borrow().clone(),
      source_replay_active: self.source_replay_active.borrow().clone(),
    }
  }

  fn restore(&self, snap: FlowEvidenceSnapshot) {
    *self.proof_provenance_bindings.borrow_mut() = snap.proof_provenance_bindings;
    *self.explicit_open_locals.borrow_mut() = snap.explicit_open_locals;
    *self.post_lowering_frames.borrow_mut() = snap.post_lowering_frames;
    *self.source_replay_active.borrow_mut() = snap.source_replay_active;
  }
}

/// Thread-local lookup caches and inference recursion guards.
pub(super) struct LocalCaches {
  pub(super) known_import_preserves_locals_cache: RefCell<(u64, condition_evidence::PreservesLocalsCacheMap)>,
  pub(super) active_source_traits: RefCell<Vec<(String, String)>>,
  pub(super) source_trait_cache: RefCell<HashMap<usize, source_traits::CachedSourceTrait>>,
  pub(super) inferred_callable_impl_returns: RefCell<HashSet<(String, String)>>,
  pub(super) inferred_definitions: RefCell<HashSet<(String, String)>>,
}

#[derive(Default)]
struct LocalCachesSnapshot {
  known_import_preserves_locals_cache: (u64, condition_evidence::PreservesLocalsCacheMap),
  active_source_traits: Vec<(String, String)>,
  source_trait_cache: HashMap<usize, source_traits::CachedSourceTrait>,
  inferred_callable_impl_returns: HashSet<(String, String)>,
  inferred_definitions: HashSet<(String, String)>,
}

impl LocalCaches {
  fn new() -> Self {
    Self {
      known_import_preserves_locals_cache: RefCell::new((0, foldhash::HashMap::default())),
      active_source_traits: RefCell::new(Vec::new()),
      source_trait_cache: RefCell::new(HashMap::new()),
      inferred_callable_impl_returns: RefCell::new(HashSet::new()),
      inferred_definitions: RefCell::new(HashSet::new()),
    }
  }

  fn snapshot(&self) -> LocalCachesSnapshot {
    LocalCachesSnapshot {
      known_import_preserves_locals_cache: self.known_import_preserves_locals_cache.borrow().clone(),
      active_source_traits: self.active_source_traits.borrow().clone(),
      source_trait_cache: self.source_trait_cache.borrow().clone(),
      inferred_callable_impl_returns: self.inferred_callable_impl_returns.borrow().clone(),
      inferred_definitions: self.inferred_definitions.borrow().clone(),
    }
  }

  fn restore(&self, snap: LocalCachesSnapshot) {
    *self.known_import_preserves_locals_cache.borrow_mut() = snap.known_import_preserves_locals_cache;
    *self.active_source_traits.borrow_mut() = snap.active_source_traits;
    *self.source_trait_cache.borrow_mut() = snap.source_trait_cache;
    *self.inferred_callable_impl_returns.borrow_mut() = snap.inferred_callable_impl_returns;
    *self.inferred_definitions.borrow_mut() = snap.inferred_definitions;
  }
}

/// Unified per-thread preprocessing session state.
pub(super) struct PreprocessSession {
  pub(super) audit: AuditState,
  pub(super) flags: LoweringFlags,
  pub(super) tail: TailState,
  pub(super) lexical: LexicalScopeState,
  pub(super) evidence: FlowEvidenceState,
  pub(super) caches: LocalCaches,
}

impl PreprocessSession {
  fn new() -> Self {
    Self {
      audit: AuditState::new(),
      flags: LoweringFlags::new(),
      tail: TailState::new(),
      lexical: LexicalScopeState::new(),
      evidence: FlowEvidenceState::new(),
      caches: LocalCaches::new(),
    }
  }

  /// Captures a committable checkpoint over every sub-state in this session.
  pub(super) fn checkpoint() -> SessionCheckpoint {
    SessionCheckpoint::capture()
  }

  /// Resets every sub-state in this session back to its clean initial value.
  #[cfg(test)]
  pub(super) fn reset_for_test() {
    with_session(|s| {
      s.audit.restore(AuditSnapshot::default());
      s.flags.restore(LoweringFlagsSnapshot::default());
      s.tail.restore(TailSnapshot::default());
      s.lexical.restore(LexicalScopeSnapshot::default());
      s.evidence.restore(FlowEvidenceSnapshot::default());
      s.caches.restore(LocalCachesSnapshot::default());
    });
  }
}

thread_local! {
  static PREPROCESS_SESSION: PreprocessSession = PreprocessSession::new();
}

/// Runs `f` with a shared reference to the current thread's [`PreprocessSession`].
///
/// Because each sub-state owns its own `Cell`/`RefCell`, nested or recursive
/// calls may access disjoint sub-states without borrow conflicts.
#[inline]
pub(super) fn with_session<R>(f: impl FnOnce(&PreprocessSession) -> R) -> R {
  PREPROCESS_SESSION.with(f)
}

/// Committable checkpoint over every sub-state of [`PreprocessSession`].
/// Dropping without calling [`Self::commit`] rolls back all sub-states to
/// their exact captured values, including during panic unwinding.
pub(super) struct SessionCheckpoint {
  audit: AuditSnapshot,
  flags: LoweringFlagsSnapshot,
  tail: TailSnapshot,
  lexical: LexicalScopeSnapshot,
  evidence: FlowEvidenceSnapshot,
  caches: LocalCachesSnapshot,
  committed: bool,
}

impl SessionCheckpoint {
  pub(super) fn capture() -> Self {
    with_session(|s| Self {
      audit: s.audit.snapshot(),
      flags: s.flags.snapshot(),
      tail: s.tail.snapshot(),
      lexical: s.lexical.snapshot(),
      evidence: s.evidence.snapshot(),
      caches: s.caches.snapshot(),
      committed: false,
    })
  }

  pub(super) fn commit(mut self) {
    self.committed = true;
  }

  pub(super) fn rollback(&mut self) {
    with_session(|s| {
      s.audit.restore(std::mem::take(&mut self.audit));
      s.flags.restore(std::mem::take(&mut self.flags));
      s.tail.restore(std::mem::take(&mut self.tail));
      s.lexical.restore(std::mem::take(&mut self.lexical));
      s.evidence.restore(std::mem::take(&mut self.evidence));
      s.caches.restore(std::mem::take(&mut self.caches));
    });
  }
}

impl Drop for SessionCheckpoint {
  fn drop(&mut self) {
    if !self.committed {
      self.rollback();
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{Calcit, CalcitTypeAnnotation};

  fn populate_all_substates() {
    with_session(|s| {
      s.audit.contextual_generic_typing.set(true);
      s.audit.require_assertion_proof.set(true);
      s.audit.proof_project_only.set(true);
      s.audit.single_pass_proof_mode.set(true);
      s.audit.audit_current_def_diverged.set(true);
      s.audit
        .audit_proven_defs
        .borrow_mut()
        .insert((Arc::from("app.main"), Arc::from("f")));
      *s.audit.resolved_source_usage_trace.borrow_mut() = Some(vec![]);
      *s.audit.source_expression_trace.borrow_mut() = Some(SourceExpressionTrace::default());
      *s.audit.proof_error_collector.borrow_mut() = Some(ProofErrorCollector {
        owner: "app.main/f".to_owned(),
        errors: vec![],
        hard_failure: true,
      });
      *s.audit.visited_defs_trace.borrow_mut() = Some(HashSet::from(["app.main/f".to_owned()]));
      *s.audit.broad_type_call_owner.borrow_mut() = Some((Arc::from("app.main"), Arc::from("f"), vec![]));
      s.audit.redundant_hint_suppressed.set(true);
      s.audit.test_deny_migration_warnings.set(true);
      s.audit.test_strict_types.set(true);
      s.audit.test_project_namespaces.borrow_mut().insert(Arc::from("app.main"));

      s.flags
        .preprocess_compile_guard
        .borrow_mut()
        .insert((Arc::from("app.main"), Arc::from("f")));
      s.flags.preprocess_depth.set(3);
      s.flags.in_case_body_verification.set(true);
      s.flags.in_generated_specialization.set(true);
      s.flags.in_let_lambda_recheck.set(true);
      s.flags.perceus_ref_safe_depth.set(2);
      s.flags.rechecking_let_lambdas.borrow_mut().push(42);
      *s.flags.defimpl_method_context.borrow_mut() = Some(Arc::new(migration_checks::DefimplMethodContext { methods: HashMap::new() }));

      s.tail.depth.set(5);
      *s.tail.expected.borrow_mut() = Some((
        5,
        tail_context::Expected {
          annotation: Arc::new(CalcitTypeAnnotation::Number),
          position: std::borrow::Cow::Borrowed("test"),
          location: None,
          callback: None,
        },
      ));

      *s.lexical.current_fn_features.borrow_mut() = Some(Arc::new(HashSet::from([EdnTag::new("io")])));
      *s.lexical.current_fn_open_reason.borrow_mut() = Some(calcit::FnOpenReason::Host);
      s.lexical.host_nullish_return_forms.borrow_mut().insert(99);
      s.lexical.host_sink_frames.borrow_mut().push(lexical_scopes::HostSinkFrameState {
        is_sink: true,
        arg_host_nullish: false,
        form: Calcit::Nil,
        head_is_local: false,
      });
      *s.lexical.assignable_locals.borrow_mut() = Some(HashSet::from([Arc::from("x")]));

      s.evidence
        .proof_provenance_bindings
        .borrow_mut()
        .insert((Arc::from("app.main"), Arc::from("f"), Arc::from("x")), vec![]);
      s.evidence.post_lowering_frames.borrow_mut().push(vec![]);

      s.caches.known_import_preserves_locals_cache.borrow_mut().0 = 7;
      s.caches
        .active_source_traits
        .borrow_mut()
        .push(("app.main".to_owned(), "T".to_owned()));
      s.caches
        .inferred_callable_impl_returns
        .borrow_mut()
        .insert(("app.main".to_owned(), "f".to_owned()));
      s.caches
        .inferred_definitions
        .borrow_mut()
        .insert(("app.main".to_owned(), "g".to_owned()));
    });
  }

  fn assert_all_substates_default() {
    with_session(|s| {
      assert!(!s.audit.contextual_generic_typing.get());
      assert!(!s.audit.require_assertion_proof.get());
      assert!(!s.audit.proof_project_only.get());
      assert!(!s.audit.single_pass_proof_mode.get());
      assert!(!s.audit.audit_current_def_diverged.get());
      assert!(s.audit.audit_proven_defs.borrow().is_empty());
      assert!(s.audit.resolved_source_usage_trace.borrow().is_none());
      assert!(s.audit.source_expression_trace.borrow().is_none());
      assert!(s.audit.proof_error_collector.borrow().is_none());
      assert!(s.audit.visited_defs_trace.borrow().is_none());
      assert!(s.audit.isolated_js_ffi_scope.borrow().is_none());
      assert!(s.audit.broad_type_call_owner.borrow().is_none());
      assert!(!s.audit.redundant_hint_suppressed.get());
      assert!(!s.audit.test_deny_migration_warnings.get());
      assert!(!s.audit.test_strict_types.get());
      assert!(s.audit.test_project_namespaces.borrow().is_empty());

      assert!(s.flags.preprocess_compile_guard.borrow().is_empty());
      assert_eq!(s.flags.preprocess_depth.get(), 0);
      assert!(!s.flags.in_case_body_verification.get());
      assert!(!s.flags.in_generated_specialization.get());
      assert!(!s.flags.in_let_lambda_recheck.get());
      assert_eq!(s.flags.perceus_ref_safe_depth.get(), 0);
      assert!(s.flags.rechecking_let_lambdas.borrow().is_empty());
      assert!(s.flags.deferred_let_lambdas.borrow().is_empty());
      assert!(s.flags.defimpl_method_context.borrow().is_none());

      assert_eq!(s.tail.depth.get(), 0);
      assert!(s.tail.expected.borrow().is_none());

      assert!(s.lexical.current_fn_features.borrow().is_none());
      assert!(s.lexical.current_fn_open_reason.borrow().is_none());
      assert!(s.lexical.host_nullish_return_forms.borrow().is_empty());
      assert!(s.lexical.host_sink_frames.borrow().is_empty());
      assert!(s.lexical.assignable_locals.borrow().is_none());

      assert!(s.evidence.proof_provenance_bindings.borrow().is_empty());
      assert!(s.evidence.explicit_open_locals.borrow().is_empty());
      assert!(s.evidence.post_lowering_frames.borrow().is_empty());
      assert!(s.evidence.source_replay_active.borrow().is_none());

      assert_eq!(s.caches.known_import_preserves_locals_cache.borrow().0, 0);
      assert!(s.caches.active_source_traits.borrow().is_empty());
      assert!(s.caches.source_trait_cache.borrow().is_empty());
      assert!(s.caches.inferred_callable_impl_returns.borrow().is_empty());
      assert!(s.caches.inferred_definitions.borrow().is_empty());
    });
  }

  #[test]
  fn checkpoint_rollback_restores_all_substates_including_on_unwind() {
    PreprocessSession::reset_for_test();
    assert_all_substates_default();

    // 1. Explicit drop rolls back all sub-states.
    {
      let _checkpoint = PreprocessSession::checkpoint();
      populate_all_substates();
      with_session(|s| {
        assert!(s.audit.require_assertion_proof.get());
        assert_eq!(s.flags.preprocess_depth.get(), 3);
        assert_eq!(s.tail.depth.get(), 5);
        assert_eq!(s.lexical.host_sink_frames.borrow().len(), 1);
        assert_eq!(s.evidence.post_lowering_frames.borrow().len(), 1);
        assert_eq!(s.caches.known_import_preserves_locals_cache.borrow().0, 7);
      });
    }
    assert_all_substates_default();

    // 2. Panic unwinding rolls back all sub-states cleanly.
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let _checkpoint = PreprocessSession::checkpoint();
      populate_all_substates();
      panic!("simulated unwind during preprocessing");
    }));
    assert!(unwound.is_err());
    assert_all_substates_default();

    // 3. Disjoint sub-states can be borrowed concurrently without RefCell conflicts.
    with_session(|s| {
      let _frames = s.lexical.host_sink_frames.borrow_mut();
      let _proven = s.audit.audit_proven_defs.borrow_mut();
      let _guard = s.flags.preprocess_compile_guard.borrow_mut();
      let _expected = s.tail.expected.borrow_mut();
      let _bindings = s.evidence.proof_provenance_bindings.borrow_mut();
      let _inferred = s.caches.inferred_definitions.borrow_mut();
    });

    // 4. Commit preserves mutations; reset_for_test clears them afterwards.
    {
      let checkpoint = PreprocessSession::checkpoint();
      populate_all_substates();
      checkpoint.commit();
    }
    with_session(|s| {
      assert!(s.audit.require_assertion_proof.get());
      assert_eq!(s.flags.preprocess_depth.get(), 3);
      assert_eq!(s.tail.depth.get(), 5);
    });

    PreprocessSession::reset_for_test();
    assert_all_substates_default();
  }
}
