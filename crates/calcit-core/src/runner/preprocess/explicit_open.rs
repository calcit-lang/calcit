//! Lexical record of locals whose open type was chosen in source (#1767).
//!
//! `Dynamic` is also the fallback for evidence inference cannot express yet
//! (heterogeneous Map entries, anonymous enum payloads, contextual callback
//! inputs). A declared parameter contract, a proven collection-member input,
//! or a `&let` alias computed from such a parameter is treated as an explicitly
//! open value that must be proved before it reaches a concrete parameter.
//! The same lexical record retains the initial write contract independently
//! of predicate refinements on references to the binding.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) type BindingKey = (Arc<str>, Arc<str>, Arc<str>);

#[derive(Clone)]
pub(super) struct LocalContract {
  explicitly_open: bool,
  annotation: Arc<CalcitTypeAnnotation>,
  static_callee: Option<Calcit>,
  callee_used: bool,
  let_lambda: Option<Arc<LetLambda>>,
  /// Shared by every copy of this binding's record, including scopes captured
  /// for let-lambda re-checks, so a `set!` revokes identity in all of them.
  identity_revoked: Arc<AtomicBool>,
}

/// A `&let`-bound lambda literal without a contextual signature (#1655). Its
/// parameters get no types from the binding, so each call re-checks the body
/// with the call's argument types, in the scope the literal was written in.
pub(super) struct LetLambda {
  pub(super) form: Calcit,
  pub(super) arity: usize,
  pub(super) scope_defs: HashSet<Arc<str>>,
  pub(super) scope_types: ScopeTypes,
  pub(super) scope_locals: ScopeLocals,
}

/// The lexical binding records visible where a `&let` lambda was written. A
/// re-check at a call site resolves the body's locals against these, so a
/// caller's shadowing binding with the same name does not stand in for them.
pub(super) struct ScopeLocals(HashMap<BindingKey, LocalContract>);

pub(super) fn capture_scope_locals() -> ScopeLocals {
  ScopeLocals(session::with_session(|s| s.evidence.explicit_open_locals.borrow().clone()))
}

/// Run `f` with the captured records in place, restoring the caller's records
/// afterwards, including on unwinding.
pub(super) fn with_scope_locals<R>(locals: &ScopeLocals, f: impl FnOnce() -> R) -> R {
  struct Restore(Option<HashMap<BindingKey, LocalContract>>);
  impl Drop for Restore {
    fn drop(&mut self) {
      if let Some(previous) = self.0.take() {
        session::with_session(|s| *s.evidence.explicit_open_locals.borrow_mut() = previous);
      }
    }
  }
  let previous = session::with_session(|s| std::mem::replace(&mut *s.evidence.explicit_open_locals.borrow_mut(), locals.0.clone()));
  let _restore = Restore(Some(previous));
  f()
}

fn binding_key(local: &CalcitLocal) -> BindingKey {
  (local.info.at_ns.clone(), local.info.at_def.clone(), local.sym.clone())
}

/// Restore lexical marks on success, rejection and unwinding. Every binding is
/// recorded, so an inner binding with inferred evidence shadows an outer
/// explicitly open one.
pub(super) struct ExplicitOpenScope(Vec<(BindingKey, Option<LocalContract>)>);

impl ExplicitOpenScope {
  pub(super) fn new() -> Self {
    Self(Vec::new())
  }

  pub(super) fn bind(&mut self, local: &Calcit, explicitly_open: bool) {
    let Calcit::Local(local) = local else {
      return;
    };
    let key = binding_key(local);
    let contract = LocalContract {
      explicitly_open,
      annotation: local.type_info.clone(),
      static_callee: None,
      callee_used: false,
      let_lambda: None,
      identity_revoked: Arc::new(AtomicBool::new(false)),
    };
    let previous = session::with_session(|s| s.evidence.explicit_open_locals.borrow_mut().insert(key.clone(), contract));
    self.0.push((key, previous));
  }
}

/// The original lexical contract, before branch evidence refines a reference.
/// Reuse the binding record so shadowing and unwinding restore both together.
pub(super) fn binding_contract(local: &CalcitLocal) -> Option<Arc<CalcitTypeAnnotation>> {
  session::with_session(|s| {
    s.evidence
      .explicit_open_locals
      .borrow()
      .get(&binding_key(local))
      .map(|contract| contract.annotation.clone())
  })
}

/// Preserve an independently resolved function value, not a matching schema.
/// Reuse the lexical binding record so parameters and shadowing clear identity.
pub(super) fn retain_static_callee(local: &Calcit, value: Option<Calcit>) {
  let Calcit::Local(local) = local else { return };
  session::with_session(|s| {
    if let Some(contract) = s.evidence.explicit_open_locals.borrow_mut().get_mut(&binding_key(local)) {
      contract.static_callee = value.filter(|value| matches!(value, Calcit::Fn { .. }));
    }
  });
}

/// Remember the source lambda bound by `&let`; parameters and shadowing
/// bindings replace the record like any other contract.
pub(super) fn retain_let_lambda(local: &Calcit, lambda: LetLambda) {
  let Calcit::Local(local) = local else { return };
  session::with_session(|s| {
    if let Some(contract) = s.evidence.explicit_open_locals.borrow_mut().get_mut(&binding_key(local)) {
      contract.let_lambda = Some(Arc::new(lambda));
    }
  });
}

/// The lambda a call head refers to, while the reference keeps the binding's
/// original contract.
pub(super) fn let_lambda(local: &CalcitLocal, types: &ScopeTypes) -> Option<Arc<LetLambda>> {
  session::with_session(|s| {
    s.evidence
      .explicit_open_locals
      .borrow()
      .get(&binding_key(local))
      .filter(|contract| {
        !contract.identity_revoked.load(Ordering::Relaxed)
          && contract.annotation == local.type_info
          && types.get(&local.sym).is_none_or(|annotation| *annotation == contract.annotation)
      })
      .and_then(|contract| contract.let_lambda.clone())
  })
}

/// Return identity only while both the binding and its reference retain the
/// original contract; an explicit replacement contract must stand on its own.
pub(super) fn static_callee(local: &CalcitLocal, types: &ScopeTypes) -> Option<Calcit> {
  session::with_session(|s| {
    s.evidence
      .explicit_open_locals
      .borrow()
      .get(&binding_key(local))
      .filter(|contract| {
        !contract.identity_revoked.load(Ordering::Relaxed)
          && contract.annotation == local.type_info
          && types.get(&local.sym).is_none_or(|annotation| *annotation == contract.annotation)
      })
      .and_then(|contract| contract.static_callee.clone())
  })
}

/// An implementation-specific contextual proof requires a stable callee.
pub(super) fn note_callee_use(head: &Calcit) {
  let Calcit::Local(local) = head else { return };
  session::with_session(|s| {
    if let Some(contract) = s.evidence.explicit_open_locals.borrow_mut().get_mut(&binding_key(local)) {
      contract.callee_used = true;
    }
  });
}

/// Writes revoke identity. A previously borrowed identity cannot remain valid
/// in captured callbacks or subsequent loop iterations merely because the
/// replacement has the same open function signature.
pub(super) fn invalidate_static_callee(local: &CalcitLocal) -> bool {
  session::with_session(|s| {
    let mut marks = s.evidence.explicit_open_locals.borrow_mut();
    let Some(contract) = marks.get_mut(&binding_key(local)) else {
      return false;
    };
    contract.static_callee = None;
    contract.let_lambda = None;
    contract.identity_revoked.store(true, Ordering::Relaxed);
    contract.callee_used
  })
}

impl Drop for ExplicitOpenScope {
  fn drop(&mut self) {
    session::with_session(|s| {
      let mut marks = s.evidence.explicit_open_locals.borrow_mut();
      for (key, previous) in self.0.drain(..).rev() {
        match previous {
          Some(previous) => {
            marks.insert(key, previous);
          }
          None => {
            marks.remove(&key);
          }
        }
      }
    });
  }
}

/// Whether an expression reads a local marked as explicitly open. Nested
/// function bodies are skipped: they bind their own parameters and produce a
/// callable rather than the open value itself.
pub(super) fn reads_explicitly_open_local(value: &Calcit) -> bool {
  let any_marked = session::with_session(|s| {
    s.evidence
      .explicit_open_locals
      .borrow()
      .values()
      .any(|contract| contract.explicitly_open)
  });
  any_marked && reads_marked_local(value)
}

fn reads_marked_local(value: &Calcit) -> bool {
  match value {
    Calcit::Local(local) => session::with_session(|s| {
      s.evidence
        .explicit_open_locals
        .borrow()
        .get(&binding_key(local))
        .is_some_and(|contract| contract.explicitly_open)
    }),
    Calcit::List(items) => {
      if matches!(
        items.first(),
        Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::Quote | CalcitSyntax::HintFn, _))
      ) {
        return false;
      }
      items.iter().any(reads_marked_local)
    }
    _ => false,
  }
}
