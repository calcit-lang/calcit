//! Post-lowering invariant validation (#1553, #1938, #1939).
//!
//! Preprocess resolves, infers, checks and rewrites in one walk. This module
//! re-examines the *final* tree of every definition after all rewrites, so a
//! construct that lost type evidence or skipped a check during lowering is
//! reported once, in one place, instead of per construct.
//!
//! The pass is a compiler-internal debug aid: it only runs when the
//! `CALCIT_LINT_CORE` environment variable is `1` (CI sets it for the core
//! checks) and reports violations as internal compiler errors that carry the
//! rewrite origin chain. It never changes the tree and adds no user-facing
//! diagnostic code.
//!
//! Invariants enforced:
//! - (a) every checked node in the final tree has a static type (including user
//!   `Dynamic`) or an explicit justified `Unknown` classification, never missing
//!   inference silently filled in as `Dynamic` (#1938);
//! - (b) a lowering recorded at a rewrite point (`method-inline`,
//!   `typed-access`, `trait-call`, `struct-field-index`, `tag-field-access`,
//!   `macro-expansion`, `match-lowering`) must produce a node whose inferred type still proves
//!   the pre-rewrite type (#1553, #1939);
//! - (c) every `Proc` call, every call to a compiled user function and every
//!   `recur` in the final tree passes the same argument checks as the source
//!   form; a check that fires on the final tree
//!   but was never reported during preprocess means the lowered node skipped
//!   a check. When a recorded rewrite produced the call node, the violation
//!   also names that rewrite, so the origin chain points at the lowering.
//!   Such a call was checked in its source shape (for example as a method
//!   call), whose warning text differs from the lowered call's; a warning
//!   preprocess reported at the same call location therefore counts as the
//!   check having run.
use super::*;
use crate::calcit::CalcitErrProvenance;

/// The rewrite point that produced a lowered node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RewriteOrigin {
  /// `recv .method args` resolved to a direct callable.
  MethodInline,
  /// `get` / `nth` / `first` / `last` lowered to guarded `Option :some` / `Option :none`.
  TypedAccess,
  /// A trait-bounded method call lowered to `&trait-call`.
  TraitCall,
  /// `&struct:get` / `&struct:assoc` / `&struct:with` on a known struct
  /// lowered to the field-index procedures.
  StructFieldIndex,
  /// `(value :field)` or `(:field value)` on a known struct lowered to `&struct:nth`.
  TagFieldAccess,
  /// A macro with a concrete `Expr<T>` expansion contract expanded into its lowered form.
  MacroExpansion,
  /// A literal or nested/guarded `match` lowered into `&let` / `if` / 1-level `match`.
  MatchLowering,
}

impl RewriteOrigin {
  fn label(self) -> &'static str {
    match self {
      Self::MethodInline => "method-inline",
      Self::TypedAccess => "typed-access",
      Self::TraitCall => "trait-call",
      Self::StructFieldIndex => "struct-field-index",
      Self::TagFieldAccess => "tag-field-access",
      Self::MacroExpansion => "macro-expansion",
      Self::MatchLowering => "match-lowering",
    }
  }
}

/// Explicit three-way classification of a checked node's type evidence (#1938).
/// Distinguishes inferred types (including user-declared `Dynamic`), justified
/// open/untyped `Unknown` boundaries, and broken missing inference (`Uninferred`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NodeTypeEvidence {
  Typed(Arc<CalcitTypeAnnotation>),
  ExplicitUnknown(&'static str),
  Uninferred(&'static str),
}

impl NodeTypeEvidence {
  fn label(&self) -> String {
    match self {
      Self::Typed(ty) => ty.to_brief_string(),
      Self::ExplicitUnknown(reason) => format!("Unknown({reason})"),
      Self::Uninferred(reason) => format!("<uninferred: {reason}>"),
    }
  }
}

/// Pre-rewrite evidence captured at a rewrite point.
#[derive(Debug, Clone)]
pub(super) struct RewriteEvidence {
  origin: RewriteOrigin,
  before_form: Calcit,
  before_type: Arc<CalcitTypeAnnotation>,
  after_form: Calcit,
  after_evidence: NodeTypeEvidence,
  location: Option<NodeLocation>,
}

/// Whether the validation pass is switched on.
pub(super) fn enabled() -> bool {
  static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("CALCIT_LINT_CORE").is_ok_and(|value| value == "1"));
  *ON
}

/// Evidence frame of one definition; nested definitions compiled on demand get
/// their own frame.
pub(super) struct Scope {
  active: bool,
}

/// A position in the current definition's evidence, not in a nested definition.
pub(super) struct Checkpoint {
  depth: usize,
  len: usize,
}

impl Scope {
  pub(super) fn enter() -> Self {
    let active = enabled();
    if active {
      session::with_session(|s| s.evidence.post_lowering_frames.borrow_mut().push(Vec::new()));
    }
    Self { active }
  }

  pub(super) fn checkpoint() -> Option<Checkpoint> {
    session::with_session(|s| {
      let frames = s.evidence.post_lowering_frames.borrow();
      frames.last().map(|frame| Checkpoint {
        depth: frames.len(),
        len: frame.len(),
      })
    })
  }

  /// Drop evidence of a discarded traversal without touching its caller's frame.
  pub(super) fn rollback(checkpoint: Option<Checkpoint>) {
    if let Some(checkpoint) = checkpoint {
      session::with_session(|s| {
        let mut frames = s.evidence.post_lowering_frames.borrow_mut();
        assert_eq!(frames.len(), checkpoint.depth, "rewrite rollback must stay in its definition frame");
        frames.last_mut().expect("checkpoint retains its frame").truncate(checkpoint.len);
      });
    }
  }

  /// Take the evidence recorded for this definition.
  pub(super) fn finish(mut self) -> Vec<RewriteEvidence> {
    if !self.active {
      return Vec::new();
    }
    self.active = false;
    session::with_session(|s| s.evidence.post_lowering_frames.borrow_mut().pop().unwrap_or_default())
  }
}

impl Drop for Scope {
  fn drop(&mut self) {
    if self.active {
      session::with_session(|s| {
        s.evidence.post_lowering_frames.borrow_mut().pop();
      });
    }
  }
}

/// Record the pre-rewrite type inferred from `before` and the evidence of `after`.
/// `before` is only built when the pass is enabled.
pub(super) fn record_rewrite(
  origin: RewriteOrigin,
  before: impl FnOnce() -> Calcit,
  after: &Calcit,
  scope_types: &ScopeTypes,
  source_location: Option<NodeLocation>,
) {
  if !enabled() {
    return;
  }
  let before = before();
  let Some(before_type) = infer_type_from_expr(&before, scope_types) else {
    return;
  };
  record_rewrite_with_expected_type(origin, || before, before_type, after, scope_types, source_location);
}

/// Record a rewrite whose pre-rewrite type comes from an explicit source contract
/// (such as a `Macro`'s `Expr<T>` expansion signature) rather than re-inferring the
/// unexpanded syntax form.
pub(super) fn record_rewrite_with_expected_type(
  origin: RewriteOrigin,
  before: impl FnOnce() -> Calcit,
  before_type: Arc<CalcitTypeAnnotation>,
  after: &Calcit,
  scope_types: &ScopeTypes,
  source_location: Option<NodeLocation>,
) {
  if !enabled() {
    return;
  }
  let before = before();
  let after_evidence = classify_node_evidence(after, scope_types, None);
  let evidence = RewriteEvidence {
    origin,
    before_form: before.clone(),
    before_type,
    after_form: after.clone(),
    after_evidence,
    location: source_location.or_else(|| find_calcit_location_matching(&before, |_| true)),
  };
  session::with_session(|s| {
    if let Some(frame) = s.evidence.post_lowering_frames.borrow_mut().last_mut() {
      frame.push(evidence);
    }
  });
}

fn classify_list_call_evidence(
  expr: &Calcit,
  items: &CalcitList,
  scope: &ScopeTypes,
  call_stack: Option<&CallStackList>,
) -> NodeTypeEvidence {
  if let Some(inferred) = infer_type_from_expr(expr, scope) {
    return NodeTypeEvidence::Typed(inferred);
  }
  match items.first() {
    Some(Calcit::Proc(CalcitProc::Recur)) => NodeTypeEvidence::ExplicitUnknown("tail-recur control transfer"),
    Some(Calcit::Proc(CalcitProc::NativeStructNth)) => {
      let known_struct = items
        .get(1)
        .and_then(|receiver| resolve_type_value(receiver, scope))
        .and_then(|ty| ty.resolve_to_struct());
      if let Some(struct_def) = known_struct
        && matches!(items.get(2), Some(Calcit::Number(n)) if (*n as usize) < struct_def.fields.len())
      {
        NodeTypeEvidence::Uninferred("known struct field index failed to infer")
      } else {
        NodeTypeEvidence::ExplicitUnknown("dynamic or invalid struct-nth access")
      }
    }
    Some(Calcit::Proc(CalcitProc::NativeStructGet)) => NodeTypeEvidence::ExplicitUnknown("dynamic or missing struct-get field"),
    Some(Calcit::Proc(proc)) => {
      if proc.get_type_signature().is_none() {
        NodeTypeEvidence::ExplicitUnknown("intrinsic proc without static signature")
      } else {
        NodeTypeEvidence::Uninferred("typed proc inference returned none")
      }
    }
    Some(head @ (Calcit::Import(_) | Calcit::Fn { .. })) => {
      let info = match (head, call_stack) {
        (Calcit::Fn { info, .. }, _) => Some(info.clone()),
        (Calcit::Import(_), Some(stack)) => resolved_user_fn(head, stack),
        _ => None,
      };
      if let Some(info) = info
        && info.generics.is_empty()
        && !info.return_type.contains_type_var()
        && !matches!(info.return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        NodeTypeEvidence::Uninferred("compiled non-generic callee inference returned none")
      } else {
        NodeTypeEvidence::ExplicitUnknown("generic, uncompiled, or open callee")
      }
    }
    Some(Calcit::Local(_) | Calcit::Registered(_) | Calcit::Symbol { .. } | Calcit::List(_)) => {
      NodeTypeEvidence::ExplicitUnknown("dynamic, generic, or unresolved callable expression")
    }
    Some(Calcit::Method(_, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_))) => {
      NodeTypeEvidence::ExplicitUnknown("dynamic or unresolved method receiver")
    }
    Some(Calcit::Method(..)) => NodeTypeEvidence::ExplicitUnknown("untyped method/property access"),
    Some(Calcit::Syntax(
      CalcitSyntax::If | CalcitSyntax::Match | CalcitSyntax::Try | CalcitSyntax::CoreLet | CalcitSyntax::Reset,
      _,
    )) => NodeTypeEvidence::ExplicitUnknown("unjoined, diverging, or open control-flow branches"),
    Some(Calcit::Syntax(CalcitSyntax::CallSpread, _)) => {
      NodeTypeEvidence::ExplicitUnknown("spread call over dynamic or unproven arguments")
    }
    Some(Calcit::Syntax(CalcitSyntax::DynBox, _)) => {
      if matches!(items.get(2), Some(Calcit::Trait(_))) {
        NodeTypeEvidence::Uninferred("dyn box over known trait returned none")
      } else {
        NodeTypeEvidence::ExplicitUnknown("dynamic trait box target")
      }
    }
    Some(Calcit::Syntax(
      CalcitSyntax::AssertType
      | CalcitSyntax::UnsafeCoerce
      | CalcitSyntax::JsCast
      | CalcitSyntax::TryJsCast
      | CalcitSyntax::TryJs
      | CalcitSyntax::ToJsDict
      | CalcitSyntax::ParseCirruEdnAs
      | CalcitSyntax::TryParseCirruEdnAs
      | CalcitSyntax::FormatCirruEdnAs
      | CalcitSyntax::TryParseJsonAs
      | CalcitSyntax::FormatJsonAs
      | CalcitSyntax::DecodeMapAs
      | CalcitSyntax::TryDecodeMapAs
      | CalcitSyntax::AnyBox
      | CalcitSyntax::AnyDowncast,
      _,
    )) => NodeTypeEvidence::Uninferred("type annotation form inference returned none"),
    _ => NodeTypeEvidence::ExplicitUnknown("unannotated non-call expression list"),
  }
}

/// Classify any expression node into `Typed`, `ExplicitUnknown`, or `Uninferred` (#1938).
fn classify_node_evidence(expr: &Calcit, scope: &ScopeTypes, call_stack: Option<&CallStackList>) -> NodeTypeEvidence {
  if let Some(inferred) = infer_type_from_expr(expr, scope) {
    return NodeTypeEvidence::Typed(inferred);
  }
  match expr {
    Calcit::List(items) if !items.is_empty() => classify_list_call_evidence(expr, items, scope, call_stack),
    _ => NodeTypeEvidence::ExplicitUnknown("non-call expression without static value type"),
  }
}

fn should_enforce_invariant_a(items: &CalcitList) -> bool {
  matches!(
    items.first(),
    Some(
      Calcit::Proc(_)
        | Calcit::Import(_)
        | Calcit::Fn { .. }
        | Calcit::Method(..)
        | Calcit::Syntax(
          CalcitSyntax::If
            | CalcitSyntax::Match
            | CalcitSyntax::Try
            | CalcitSyntax::TryJs
            | CalcitSyntax::ToJsDict
            | CalcitSyntax::CoreLet
            | CalcitSyntax::Reset
            | CalcitSyntax::AssertType
            | CalcitSyntax::ParseCirruEdnAs
            | CalcitSyntax::TryParseCirruEdnAs
            | CalcitSyntax::FormatCirruEdnAs
            | CalcitSyntax::TryParseJsonAs
            | CalcitSyntax::FormatJsonAs
            | CalcitSyntax::AnyBox
            | CalcitSyntax::AnyDowncast
            | CalcitSyntax::DynBox,
          _
        )
    )
  ) && !matches!(items.first(), Some(Calcit::Proc(CalcitProc::Recur)))
}

struct Violation {
  invariant: &'static str,
  detail: String,
  location: Option<NodeLocation>,
  chain: Vec<CalcitErrProvenance>,
}

fn chain_item(kind: &str, operation: String, location: Option<&NodeLocation>, type_text: String) -> CalcitErrProvenance {
  CalcitErrProvenance {
    kind: kind.to_owned(),
    operation,
    definition: location.map(|location| format!("{}/{}", location.ns, location.def)),
    path: location.map(|location| {
      if location.coord.is_empty() {
        "code".to_owned()
      } else {
        format!("code@{}", location.coord.iter().map(u16::to_string).collect::<Vec<_>>().join("."))
      }
    }),
    r#type: type_text.clone(),
    output_type: type_text,
    flow: "post-lowering".to_owned(),
    migration: "Compiler-internal: preserve the pre-rewrite evidence at the rewrite point; do not exempt the definition.".to_owned(),
  }
}

/// The source form and the lowered form of one recorded rewrite.
fn rewrite_chain(item: &RewriteEvidence) -> [CalcitErrProvenance; 2] {
  [
    chain_item(
      "source",
      item.before_form.to_string(),
      item.location.as_ref(),
      item.before_type.to_brief_string(),
    ),
    chain_item(
      "lowering",
      format!("{} => {}", item.origin.label(), item.after_form),
      item.location.as_ref(),
      item.after_evidence.label(),
    ),
  ]
}

/// Origin chain of a call node: the call itself, then every recorded rewrite
/// that produced it.
fn call_chain(operation: String, location: Option<&NodeLocation>, rewrites: &[&RewriteEvidence]) -> Vec<CalcitErrProvenance> {
  let mut chain = vec![chain_item("call", operation, location, String::new())];
  chain.extend(rewrites.iter().flat_map(|item| rewrite_chain(item)));
  chain
}

/// Visit executable list nodes of a lowered tree while maintaining lexical
/// parameter and binding types (#1938). Skips non-executable syntax slots
/// (parameter lists, `hint-fn`, `quote`, `let` binding pairs, match patterns,
/// and type arguments in annotation syntax forms).
fn visit_checked_nodes(expr: &Calcit, scope: &ScopeTypes, namespace: &str, visit: &mut impl FnMut(&Calcit, &CalcitList, &ScopeTypes)) {
  let Calcit::List(items) = expr else {
    return;
  };
  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::Quasiquote | CalcitSyntax::HintFn, _)) => return,
    Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)) => {
      let mut nested = scope.clone();
      let generics = scope.generic_names();
      for form in items.iter().skip(3) {
        if let Some(annotation) = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, &generics)
          && let CalcitTypeAnnotation::Fn(signature) = annotation.as_ref()
        {
          nested.bind_function_generics(signature, namespace);
          if let Some(aliases) = CalcitTypeAnnotation::checked_hint_binder_aliases(form, &generics) {
            nested.bind_generic_aliases(&aliases);
          }
        }
      }
      if let Some(Calcit::List(params)) = items.get(2) {
        for param in params.iter() {
          if let Calcit::Local(local) = param {
            nested.bind_parameter(local.sym.clone(), local.type_info.clone());
          }
        }
      }
      visit(expr, items, &nested);
      for body in items.iter().skip(3) {
        visit_checked_nodes(body, &nested, namespace, visit);
      }
      return;
    }
    Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)) => return,
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
      visit(expr, items, scope);
      if let Some(Calcit::List(pair)) = items.get(1)
        && let Some(rhs) = pair.get(1)
      {
        visit_checked_nodes(rhs, scope, namespace, visit);
      }
      let let_scope = if let Some(Calcit::List(pair)) = items.get(1)
        && let Some(Calcit::Local(local)) = pair.first()
        && !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        let mut next = scope.clone();
        next.insert(local.sym.clone(), local.type_info.clone());
        next
      } else {
        super::type_inference::core_let_scope(items, scope)
      };
      for body in items.iter().skip(2) {
        visit_checked_nodes(body, &let_scope, namespace, visit);
      }
      return;
    }
    Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
      visit(expr, items, scope);
      if let Some(cond) = items.get(1) {
        visit_checked_nodes(cond, scope, namespace, visit);
        let narrowing = super::condition_evidence::infer(cond, scope);
        let cond_is_bool_literal = matches!(cond, Calcit::Bool(_));
        let prune_dead = !cond_is_bool_literal && narrowing.preserves_locals;
        let prune_true = prune_dead && !narrowing.true_reachable && narrowing.false_reachable;
        let prune_false = prune_dead && narrowing.true_reachable && !narrowing.false_reachable;
        if !prune_true && let Some(then_branch) = items.get(2) {
          let mut true_scope = scope.clone();
          for (sym, inferred) in &narrowing.when_true {
            true_scope.refine(sym.clone(), inferred.clone());
          }
          visit_checked_nodes(then_branch, &true_scope, namespace, visit);
        }
        if !prune_false && let Some(else_branch) = items.get(3) {
          let mut false_scope = scope.clone();
          for (sym, inferred) in &narrowing.when_false {
            false_scope.refine(sym.clone(), inferred.clone());
          }
          visit_checked_nodes(else_branch, &false_scope, namespace, visit);
        }
      }
      return;
    }
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
      visit(expr, items, scope);
      if let Some(scrutinee) = items.get(1) {
        visit_checked_nodes(scrutinee, scope, namespace, visit);
      }
      if let Some(branches) = super::type_inference::preprocessed_match_branches(items) {
        for (pattern, body) in branches {
          let mut branch_scope = scope.clone();
          super::type_inference::bind_pattern_scope(pattern, &mut branch_scope);
          visit_checked_nodes(body, &branch_scope, namespace, visit);
        }
      }
      return;
    }
    Some(Calcit::Syntax(
      CalcitSyntax::AssertType
      | CalcitSyntax::UnsafeCoerce
      | CalcitSyntax::JsCast
      | CalcitSyntax::TryJsCast
      | CalcitSyntax::TryJs
      | CalcitSyntax::ToJsDict
      | CalcitSyntax::ParseCirruEdnAs
      | CalcitSyntax::TryParseCirruEdnAs
      | CalcitSyntax::FormatCirruEdnAs
      | CalcitSyntax::TryParseJsonAs
      | CalcitSyntax::FormatJsonAs
      | CalcitSyntax::DecodeMapAs
      | CalcitSyntax::TryDecodeMapAs
      | CalcitSyntax::AnyDowncast
      | CalcitSyntax::DynBox,
      _,
    )) => {
      visit(expr, items, scope);
      if let Some(target) = items.get(1) {
        visit_checked_nodes(target, scope, namespace, visit);
      }
      return;
    }
    _ => {}
  }
  visit(expr, items, scope);
  for item in items.iter() {
    visit_checked_nodes(item, scope, namespace, visit);
  }
}

/// Warning text with the enclosing definition name erased: the source check
/// sometimes cannot name the definition (`ns/??`) while the final tree can.
fn normalized_message(message: &str, ns: &str, def: &str) -> String {
  message
    .replace(&format!("{ns}/{def}"), "<def>")
    .replace(&format!("{ns}/??"), "<def>")
}

fn reported_messages(reported: &[LocatedWarning], ns: &str, def: &str) -> HashSet<String> {
  reported
    .iter()
    .map(|warning| normalized_message(warning.message(), ns, def))
    .collect()
}

/// Validate the final tree of one definition. Returns an internal compiler
/// error that lists every violation with its origin chain.
pub(super) fn validate_definition(
  ns: &str,
  def: &str,
  resolved: &Calcit,
  reported: &[LocatedWarning],
  evidence: &[RewriteEvidence],
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  // The reported set only matters when a re-check finds something, so build it lazily.
  let known_set = std::cell::OnceCell::new();
  let known = |message: &str| {
    known_set
      .get_or_init(|| reported_messages(reported, ns, def))
      .contains(&normalized_message(message, ns, def))
  };
  // A rewritten call was checked in its source shape, so its warning text can
  // differ from the lowered call's; the shared call location identifies it.
  let reported_at = |location: Option<&NodeLocation>, rewritten: bool| {
    rewritten && location.is_some_and(|location| reported.iter().any(|warning| warning.location() == location))
  };
  let mut violations: Vec<Violation> = vec![];
  let mut live: Vec<&RewriteEvidence> = vec![];

  visit_checked_nodes(resolved, &ScopeTypes::new(), ns, &mut |node, items, scope| {
    let produced_by = evidence.iter().filter(|item| item.after_form == *node).collect::<Vec<_>>();
    live.extend(produced_by.iter().copied());
    if should_enforce_invariant_a(items)
      && let NodeTypeEvidence::Uninferred(reason) = classify_list_call_evidence(node, items, scope, Some(call_stack))
    {
      let location = find_calcit_location_matching(node, |location| location.def.as_ref() != GENERATED_DEF);
      let op = items.first().map_or_else(String::new, ToString::to_string);
      violations.push(Violation {
        invariant: "(a) every checked node has a type or explicit Unknown",
        detail: format!("node `{node}` lost static type evidence without explicit Unknown: {reason}"),
        location: location.clone(),
        chain: call_chain(op, location.as_ref(), &produced_by),
      });
    }
    // A lowered call can retain only an operand coordinate, not its source
    // call coordinate. Every matching rewrite must have its own reported
    // check, and any retained operand must belong to a matching source call.
    let source_rewrites_checked = |location: Option<&NodeLocation>| {
      !produced_by.is_empty()
        && produced_by.iter().all(|rewrite| reported_at(rewrite.location.as_ref(), true))
        // A coordinate from another definition, such as the `fn` macro body
        // a callback expanded from, is not an operand of this source call.
        && location.is_none_or(|location| {
          location.ns.as_ref() != ns || location.def.as_ref() != def
            || produced_by.iter().any(|rewrite| {
            rewrite.location.as_ref().is_some_and(|source| {
              source.ns == location.ns && source.def == location.def && location.coord.starts_with(source.coord.as_slice())
            })
          })
        })
    };
    match items.first() {
      Some(Calcit::Proc(CalcitProc::Recur)) => {}
      Some(Calcit::Proc(proc)) => {
        let recheck = RefCell::new(vec![]);
        let location = find_calcit_location_matching(node, |location| location.def.as_ref() != GENERATED_DEF);
        check_proc_arg_types(proc, &items.drop_left(), scope, ns, def, location.clone(), &recheck);
        let already_checked = reported_at(location.as_ref(), !produced_by.is_empty()) || source_rewrites_checked(location.as_ref());
        for warning in recheck
          .borrow()
          .iter()
          .filter(|warning| !already_checked && !known(warning.message()))
        {
          violations.push(Violation {
            invariant: "(c) every call node is checked",
            detail: format!(
              "the final tree fails a Proc argument check that preprocess never reported: {}",
              warning.message()
            ),
            location: location.clone(),
            chain: call_chain(proc.as_ref().to_owned(), location.as_ref(), &produced_by),
          });
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _)) => {
        check_recur_in_function(ns, def, items, scope, &known, &mut violations)
      }
      Some(head @ (Calcit::Import(_) | Calcit::Fn { .. })) => {
        let Some(info) = resolved_user_fn(head, call_stack) else {
          return;
        };
        let recheck = RefCell::new(vec![]);
        let location = find_calcit_location_matching(node, |location| location.def.as_ref() != GENERATED_DEF);
        let call_info = CallTypeCheckInfo {
          file_ns: ns,
          def_name: def,
          call_location: location.clone(),
        };
        check_user_fn_arg_types(&info, head, &items.drop_left(), scope, &call_info, &recheck);
        let already_checked = reported_at(location.as_ref(), !produced_by.is_empty()) || source_rewrites_checked(location.as_ref());
        for warning in recheck
          .borrow()
          .iter()
          .filter(|warning| !already_checked && !known(warning.message()))
        {
          violations.push(Violation {
            invariant: "(c) every call node is checked",
            detail: format!(
              "the final tree fails a function argument check that preprocess never reported: {}",
              warning.message()
            ),
            location: location.clone(),
            chain: call_chain(format!("{}/{}", info.def_ns, info.name), location.as_ref(), &produced_by),
          });
        }
      }
      _ => {}
    }
  });

  for item in live {
    if matches!(item.before_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }
    match &item.after_evidence {
      NodeTypeEvidence::Uninferred(reason) => {
        violations.push(Violation {
          invariant: "(a) every checked node has a type or explicit Unknown",
          detail: format!(
            "`{}` lowering left type evidence `{}` without static type or explicit Unknown: {reason}",
            item.origin.label(),
            item.before_type.to_brief_string(),
          ),
          location: item.location.clone(),
          chain: rewrite_chain(item).to_vec(),
        });
      }
      NodeTypeEvidence::ExplicitUnknown(reason) => {
        violations.push(Violation {
          invariant: "(b) rewriting never lowers type precision",
          detail: format!(
            "`{}` lowering turned type `{}` into `Unknown({reason})`",
            item.origin.label(),
            item.before_type.to_brief_string(),
          ),
          location: item.location.clone(),
          chain: rewrite_chain(item).to_vec(),
        });
      }
      NodeTypeEvidence::Typed(after_type) => {
        if after_type.prove_with_bindings(&item.before_type, &mut HashMap::new()).is_proven() {
          continue;
        }
        // Unwrapping `def` over raw `&enum-def:new` evaluates the descriptor twice into distinct `Arc`
        // allocations; treat structurally identical declarations as precision-preserving.
        if item.origin == RewriteOrigin::MacroExpansion
          && let (CalcitTypeAnnotation::EnumDef(after_def), CalcitTypeAnnotation::EnumDef(before_def)) =
            (after_type.as_ref(), item.before_type.as_ref())
          && after_def.definition_ref() == before_def.definition_ref()
          && after_def.name() == before_def.name()
          && after_def.generics() == before_def.generics()
          && after_def.where_bounds() == before_def.where_bounds()
          && after_def.variants() == before_def.variants()
        {
          continue;
        }
        violations.push(Violation {
          invariant: "(b) rewriting never lowers type precision",
          detail: format!(
            "`{}` lowering turned type `{}` into `{}`",
            item.origin.label(),
            item.before_type.to_brief_string(),
            after_type.to_brief_string()
          ),
          location: item.location.clone(),
          chain: rewrite_chain(item).to_vec(),
        });
      }
    }
  }

  if violations.is_empty() {
    return Ok(());
  }
  let mut message = format!(
    "internal compiler error: post-lowering validation (CALCIT_LINT_CORE=1) found {} violation(s) in {ns}/{def}",
    violations.len()
  );
  for violation in &violations {
    message.push_str(&format!("\n  invariant {}: {}", violation.invariant, violation.detail));
    for link in &violation.chain {
      message.push_str(&format!(
        "\n    origin {} {} @ {}{}",
        link.kind,
        link.operation,
        link.path.as_deref().unwrap_or("-"),
        if link.r#type.is_empty() {
          String::new()
        } else {
          format!(" : {}", link.r#type)
        }
      ));
    }
  }
  let location = violations.iter().find_map(|violation| violation.location.clone());
  let mut error = CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Unexpected, message, "E_PREPROCESS", call_stack, location);
  *error.provenance = violations.into_iter().flat_map(|violation| violation.chain).collect();
  Err(error)
}

/// The user function a final-tree call head refers to. Only already compiled
/// definitions are looked up: validation never compiles or evaluates code, and
/// a definition still being compiled (a self call) has no checked contract yet.
fn resolved_user_fn(head: &Calcit, call_stack: &CallStackList) -> Option<Arc<CalcitFn>> {
  let value = match head {
    Calcit::Fn { info, .. } => return Some(info.clone()),
    Calcit::Import(CalcitImport { ns, def, .. }) => program::resolve_compiled_executable_def(ns, def, call_stack).ok().flatten(),
    _ => None,
  };
  match value {
    Some(Calcit::Fn { info, .. }) => Some(info),
    _ => None,
  }
}

/// Re-run the `recur` arity and argument checks against the lowered function.
/// Lowering may introduce `recur` after the source-level check ran.
fn check_recur_in_function(
  ns: &str,
  def: &str,
  items: &CalcitList,
  enclosing_scope: &ScopeTypes,
  known: &dyn Fn(&str) -> bool,
  violations: &mut Vec<Violation>,
) {
  let Some(Calcit::List(params)) = items.get(2) else {
    return;
  };
  let mut types: Vec<Arc<CalcitTypeAnnotation>> = vec![];
  let mut scope = enclosing_scope.clone();
  for param in params.iter() {
    match param {
      Calcit::Local(local) => {
        scope.insert(local.sym.clone(), local.type_info.clone());
        types.push(local.type_info.clone());
      }
      // Marked parameters follow their own arity rules, same as the source check.
      _ => return,
    }
  }
  let recheck = RefCell::new(vec![]);
  for body in items.iter().skip(3) {
    check_recur_args_in_expr(body, types.len(), &types, &scope, ns, def, &recheck);
  }
  for warning in recheck.borrow().iter().filter(|warning| !known(warning.message())) {
    violations.push(Violation {
      invariant: "(c) every call node is checked",
      detail: format!(
        "the final tree fails a recur check that preprocess never reported: {}",
        warning.message()
      ),
      location: Some(warning.location().clone()),
      chain: vec![chain_item("recur", "recur".to_owned(), Some(warning.location()), String::new())],
    });
  }
}

/// Regression set for the post-lowering validator (#1553). Each test builds the
/// final tree a past bug used to leave behind and asserts that the pass reports
/// it with an origin chain; the matching valid programs run under
/// `CALCIT_LINT_CORE=1` in `tests/post_lowering_cli.rs` and in CI.
#[cfg(test)]
mod tests {
  use super::*;

  fn local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from(name)),
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.post-lowering"),
        at_def: Arc::from("main"),
      }),
      location: None,
      type_info,
    })
  }

  fn number() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Number)
  }

  fn validate(tree: &Calcit, reported: &[LocatedWarning], evidence: &[RewriteEvidence]) -> Result<(), CalcitErr> {
    validate_definition("tests.post-lowering", "main", tree, reported, evidence, &CallStackList::default())
  }

  #[test]
  fn rollback_keeps_prior_evidence_and_nested_definition_frames() {
    // Construct active frames directly so this invariant is checked without
    // depending on the process-wide CALCIT_LINT_CORE switch.
    let evidence = |value| RewriteEvidence {
      origin: RewriteOrigin::MethodInline,
      before_form: Calcit::Number(value),
      before_type: number(),
      after_form: Calcit::Number(value),
      after_evidence: NodeTypeEvidence::Typed(number()),
      location: None,
    };
    assert!(session::with_session(|s| s.evidence.post_lowering_frames.borrow().is_empty()));
    session::with_session(|s| s.evidence.post_lowering_frames.borrow_mut().push(vec![evidence(1.0)]));
    let outer = Scope { active: true };
    let checkpoint = Scope::checkpoint();
    session::with_session(|s| s.evidence.post_lowering_frames.borrow_mut().last_mut().unwrap().push(evidence(2.0)));
    session::with_session(|s| s.evidence.post_lowering_frames.borrow_mut().push(vec![evidence(3.0)]));
    let nested = Scope { active: true };
    let nested_evidence = nested.finish();
    Scope::rollback(checkpoint);
    session::with_session(|s| s.evidence.post_lowering_frames.borrow_mut().last_mut().unwrap().push(evidence(4.0)));
    let retained = outer.finish();
    assert_eq!(nested_evidence.len(), 1);
    assert_eq!(nested_evidence[0].after_form, Calcit::Number(3.0));
    assert_eq!(retained.len(), 2);
    assert_eq!(retained[0].after_form, Calcit::Number(1.0));
    assert_eq!(retained[1].after_form, Calcit::Number(4.0));
    assert!(Scope::checkpoint().is_none());
    Scope::rollback(None);
  }

  /// #1428: `recur` arguments were never checked against the function type.
  #[test]
  fn recur_with_wrong_argument_type_is_reported_with_origin() {
    let tree = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from("calcit.core")),
      Calcit::Symbol {
        sym: Arc::from("count-up"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.post-lowering"),
          at_def: Arc::from("main"),
        }),
        location: None,
      },
      Calcit::from(vec![local("n", number())]),
      Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::new_str("oops")]),
    ]);
    let error = validate(&tree, &[], &[]).expect_err("an unchecked recur argument must be reported");
    assert!(
      error.msg.contains("internal compiler error: post-lowering validation"),
      "{}",
      error.msg
    );
    assert!(error.msg.contains("recur"), "{}", error.msg);
    assert!(error.msg.contains("origin recur"), "{}", error.msg);
    assert!(!error.provenance.is_empty());
  }

  #[test]
  fn recur_reported_during_preprocess_is_not_a_violation() {
    let recur_call = Calcit::from(vec![Calcit::Proc(CalcitProc::Recur), Calcit::new_str("oops")]);
    let tree = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from("calcit.core")),
      Calcit::Symbol {
        sym: Arc::from("count-up"),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.post-lowering"),
          at_def: Arc::from("main"),
        }),
        location: None,
      },
      Calcit::from(vec![local("n", number())]),
      recur_call.clone(),
    ]);
    let recheck = RefCell::new(vec![]);
    check_recur_args_in_expr(
      &recur_call,
      1,
      &[number()],
      &ScopeTypes::new(),
      "tests.post-lowering",
      "main",
      &recheck,
    );
    assert!(!recheck.borrow().is_empty(), "the source check must reject the argument");
    let reported = recheck.into_inner();
    validate(&tree, &reported, &[]).expect("a reported finding is not a lowering violation");
  }

  /// #1494: an inlined Proc method bypassed the argument type check.
  #[test]
  fn proc_call_that_skipped_argument_checks_is_reported() {
    let map = Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ));
    let call = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeMapAssoc),
      local("m", map),
      Calcit::Tag(cirru_edn::EdnTag::from("b")),
      Calcit::new_str("oops"),
    ]);
    let error = validate(&call, &[], &[]).expect_err("the lowered call must be checked");
    assert!(error.msg.contains("(c) every call node is checked"), "{}", error.msg);
    assert!(error.msg.contains("&map:assoc"), "{}", error.msg);
  }

  fn expects_number_fn() -> Calcit {
    Calcit::Fn {
      id: Arc::from("tests.post-lowering/expects-number"),
      info: Arc::new(CalcitFn {
        name: Arc::from("expects-number"),
        def_ns: Arc::from("tests.post-lowering"),
        def_ref: None,
        usage: crate::calcit::CalcitFnUsageMeta::default(),
        scope: Arc::new(CalcitScope::default()),
        args: Arc::new(CalcitFnArgs::Args(vec![0])),
        call_shape: crate::calcit::CalcitFnCallShape::fixed(1),
        body: vec![Calcit::Nil],
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![number()],
        return_type: number(),
        rest_type: None,
      }),
    }
  }

  /// A lowered call to a user function must pass the same argument checks as
  /// the source call; rewrites that build user calls (method inlining, macro
  /// expansion) would otherwise skip them.
  #[test]
  fn user_fn_call_that_skipped_argument_checks_is_reported() {
    let call = Calcit::from(vec![expects_number_fn(), Calcit::new_str("oops")]);
    let error = validate(&call, &[], &[]).expect_err("the lowered user call must be checked");
    assert!(error.msg.contains("(c) every call node is checked"), "{}", error.msg);
    assert!(error.msg.contains("function argument check"), "{}", error.msg);
    assert!(
      error.msg.contains("origin call tests.post-lowering/expects-number"),
      "{}",
      error.msg
    );

    let valid = Calcit::from(vec![expects_number_fn(), Calcit::Number(1.0)]);
    validate(&valid, &[], &[]).expect("a matching argument is valid");
  }

  /// A call produced by a recorded method inlining names that rewrite in its
  /// origin chain, so the violation points at the lowering, not only the call.
  #[test]
  fn skipped_check_on_an_inlined_call_names_the_rewrite() {
    let map = Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ));
    let call = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeMapAssoc),
      local("m", map.clone()),
      Calcit::Tag(cirru_edn::EdnTag::from("b")),
      Calcit::new_str("oops"),
    ]);
    let evidence = RewriteEvidence {
      origin: RewriteOrigin::MethodInline,
      before_form: Calcit::from(vec![Calcit::new_str(".assoc"), Calcit::new_str("m")]),
      before_type: map.clone(),
      after_form: call.clone(),
      after_evidence: NodeTypeEvidence::Typed(map),
      location: None,
    };
    let error = validate(&call, &[], &[evidence]).expect_err("the lowered call must be checked");
    assert!(error.msg.contains("(c) every call node is checked"), "{}", error.msg);
    assert!(error.msg.contains("origin call &map:assoc"), "{}", error.msg);
    assert!(error.msg.contains("origin lowering method-inline"), "{}", error.msg);
    assert!(
      error.provenance.iter().any(|link| link.kind == "lowering"),
      "{:?}",
      error.provenance
    );
  }

  /// A rewritten call was checked in its source shape: preprocess reported a
  /// method warning at the call location, with different text than the
  /// lowered call's check. That is not a skipped check.
  #[test]
  fn rewritten_call_reported_at_its_location_is_not_a_violation() {
    let at = NodeLocation::new(Arc::from("tests.post-lowering"), Arc::from("main"), Arc::new(vec![3, 2, 0]));
    let map = Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ));
    let Calcit::Local(mut receiver) = local("m", map.clone()) else {
      unreachable!()
    };
    receiver.location = Some(at.coord.clone());
    let call = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeMapAssoc),
      Calcit::Local(receiver),
      Calcit::Tag(cirru_edn::EdnTag::from("b")),
      Calcit::new_str("oops"),
    ]);
    let evidence = RewriteEvidence {
      origin: RewriteOrigin::MethodInline,
      before_form: Calcit::Nil,
      before_type: map.clone(),
      after_form: call.clone(),
      after_evidence: NodeTypeEvidence::Typed(map),
      location: None,
    };
    let source_warning = LocatedWarning::new("[Warn] Method `.assoc` arg 3 expects type `number`".to_owned(), at);
    validate(&call, &[source_warning], std::slice::from_ref(&evidence)).expect("the source-shaped check ran at this call");
    validate(&call, &[], &[evidence]).expect_err("without a reported warning the skipped check is still a violation");
  }

  /// Literal-only calls need retained source evidence, not a duplicate warning.
  #[test]
  fn literal_call_requires_checks_at_every_matching_source_rewrite() {
    let at = NodeLocation::new(Arc::from("tests.post-lowering"), Arc::from("main"), Arc::new(vec![3]));
    let other = NodeLocation::new(Arc::from("tests.post-lowering"), Arc::from("main"), Arc::new(vec![4]));
    let call = Calcit::from(vec![expects_number_fn(), Calcit::new_str("oops")]);
    let evidence = RewriteEvidence {
      origin: RewriteOrigin::MethodInline,
      before_form: Calcit::Nil,
      before_type: number(),
      after_form: call.clone(),
      after_evidence: NodeTypeEvidence::Typed(number()),
      location: Some(at.clone()),
    };
    let warning = LocatedWarning::new("[Warn] source method argument mismatch".to_owned(), at);
    let unrelated = LocatedWarning::new("[Warn] source method argument mismatch".to_owned(), other.clone());
    validate(&call, std::slice::from_ref(&warning), std::slice::from_ref(&evidence))
      .expect("retained evidence proves this literal-only call was checked");
    validate(&call, std::slice::from_ref(&unrelated), std::slice::from_ref(&evidence))
      .expect_err("a warning at another source occurrence grants no check evidence");
    validate(&call, std::slice::from_ref(&warning), &[]).expect_err("a warning alone does not prove a rewrite check");
    let duplicate = RewriteEvidence {
      location: Some(other),
      ..evidence.clone()
    };
    validate(&call, std::slice::from_ref(&warning), &[evidence.clone(), duplicate.clone()])
      .expect_err("one checked occurrence cannot hide an identical unchecked occurrence");
    validate(&call, &[warning, unrelated], &[evidence, duplicate]).expect("both source occurrences were checked");
  }

  /// A retained source call owns operand coordinates nested inside that call.
  #[test]
  fn rewritten_call_uses_its_source_check_before_operand_coordinates() {
    let at = NodeLocation::new(Arc::from("tests.post-lowering"), Arc::from("main"), Arc::new(vec![3]));
    let Calcit::Local(mut operand) = local("value", Arc::new(CalcitTypeAnnotation::String)) else {
      unreachable!()
    };
    operand.location = Some(Arc::new(vec![3, 1]));
    let call = Calcit::from(vec![expects_number_fn(), Calcit::Local(operand)]);
    let evidence = RewriteEvidence {
      origin: RewriteOrigin::MethodInline,
      before_form: Calcit::Nil,
      before_type: number(),
      after_form: call.clone(),
      after_evidence: NodeTypeEvidence::Typed(number()),
      location: Some(at.clone()),
    };
    let warning = LocatedWarning::new("[Warn] source method argument mismatch".to_owned(), at);
    validate(&call, std::slice::from_ref(&warning), std::slice::from_ref(&evidence))
      .expect("the checked source call, not its first operand, identifies the rewrite");
    validate(&call, &[], std::slice::from_ref(&evidence)).expect_err("missing checks remain violations");
    let other = NodeLocation::new(Arc::from("tests.post-lowering"), Arc::from("main"), Arc::new(vec![4]));
    let unrelated = RewriteEvidence {
      location: Some(other.clone()),
      ..evidence.clone()
    };
    let other_warning = LocatedWarning::new("[Warn] source method argument mismatch".to_owned(), other);
    validate(&call, std::slice::from_ref(&other_warning), std::slice::from_ref(&unrelated))
      .expect_err("a different source subtree cannot own this operand");
    validate(&call, std::slice::from_ref(&warning), &[evidence.clone(), unrelated.clone()])
      .expect_err("one checked occurrence cannot hide a matching unchecked occurrence");
    validate(&call, &[warning, other_warning], &[evidence, unrelated]).expect("every matching source occurrence was checked");
  }

  /// #1378: `Option :none` was re-inferred as `Option<Dynamic>` and erased the payload.
  #[test]
  fn lowering_that_erases_a_payload_type_is_reported_with_both_forms() {
    let node = Calcit::from(vec![local("lowered", calcit::DYNAMIC_TYPE.clone()), Calcit::Number(1.0)]);
    let evidence = RewriteEvidence {
      origin: RewriteOrigin::TypedAccess,
      before_form: Calcit::from(vec![Calcit::new_str("get"), Calcit::new_str("m")]),
      before_type: Arc::new(CalcitTypeAnnotation::Nullable(number())),
      after_form: node.clone(),
      after_evidence: NodeTypeEvidence::Typed(Arc::new(CalcitTypeAnnotation::Nullable(calcit::DYNAMIC_TYPE.clone()))),
      location: None,
    };
    let error = validate(&node, &[], std::slice::from_ref(&evidence)).expect_err("precision loss must be reported");
    assert!(error.msg.contains("(b) rewriting never lowers type precision"), "{}", error.msg);
    assert!(error.msg.contains("typed-access"), "{}", error.msg);
    assert!(error.msg.contains("origin source"), "{}", error.msg);
    assert!(error.msg.contains("origin lowering"), "{}", error.msg);

    // A rewrite that no longer appears in the final tree is not live evidence.
    let unrelated = Calcit::Number(1.0);
    validate(&unrelated, &[], &[evidence]).expect("only nodes that reach the final tree are validated");
  }

  #[test]
  fn struct_field_index_lowering_is_named_in_the_violation() {
    let node = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeStructNth), Calcit::Number(0.0)]);
    let evidence = RewriteEvidence {
      origin: RewriteOrigin::StructFieldIndex,
      before_form: Calcit::Nil,
      before_type: number(),
      after_form: node.clone(),
      after_evidence: NodeTypeEvidence::Typed(calcit::DYNAMIC_TYPE.clone()),
      location: None,
    };
    let error = validate(&node, &[], &[evidence]).expect_err("precision loss must be reported");
    assert!(error.msg.contains("`struct-field-index` lowering"), "{}", error.msg);
  }

  #[test]
  fn lowering_that_keeps_its_type_passes() {
    let node = Calcit::from(vec![local("lowered", number()), Calcit::Number(1.0)]);
    let evidence = RewriteEvidence {
      origin: RewriteOrigin::MethodInline,
      before_form: Calcit::Nil,
      before_type: number(),
      after_form: node.clone(),
      after_evidence: NodeTypeEvidence::Typed(number()),
      location: None,
    };
    validate(&node, &[], &[evidence]).expect("equal precision is valid");
  }

  /// #1939: `tag-field-access` and `macro-expansion` rewrites report precision drops
  /// with their source coordinate and rewrite label.
  #[test]
  fn tag_field_access_and_macro_expansion_report_precision_loss_with_origin() {
    let at = NodeLocation::new(Arc::from("tests.post-lowering"), Arc::from("main"), Arc::new(vec![4, 1]));
    let node = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeStructNth), Calcit::Number(0.0)]);
    for (origin, label) in [
      (RewriteOrigin::TagFieldAccess, "tag-field-access"),
      (RewriteOrigin::MacroExpansion, "macro-expansion"),
    ] {
      let evidence = RewriteEvidence {
        origin,
        before_form: Calcit::from(vec![Calcit::Tag(cirru_edn::EdnTag::from("x")), Calcit::new_str("p")]),
        before_type: number(),
        after_form: node.clone(),
        after_evidence: NodeTypeEvidence::Typed(calcit::DYNAMIC_TYPE.clone()),
        location: Some(at.clone()),
      };
      let error = validate(&node, &[], &[evidence]).expect_err("precision loss must fail validation");
      assert!(error.msg.contains(label), "expected `{label}` in {}", error.msg);
      assert!(error.msg.contains("code@4.1"), "expected source coordinate in {}", error.msg);
    }
  }

  /// #1938: invariant (a) distinguishes inferred `Dynamic`, justified `ExplicitUnknown`,
  /// and broken missing inference (`Uninferred`).
  #[test]
  fn invariant_a_rejects_uninferred_nodes_without_turning_them_into_dynamic() {
    let mut point_raw = crate::calcit::CalcitStructDef::from_fields(cirru_edn::EdnTag::new("Point"), vec![cirru_edn::EdnTag::new("x")]);
    point_raw.field_types = Arc::new(vec![number()]);
    let point = Arc::new(point_raw);
    let mut scope = ScopeTypes::new();
    scope.insert(Arc::from("p"), Arc::new(CalcitTypeAnnotation::struct_type(point)));
    let valid_nth = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStructNth),
      local("p", scope.get("p").unwrap().clone()),
      Calcit::Number(0.0),
    ]);
    assert!(matches!(
      classify_node_evidence(&valid_nth, &scope, None),
      NodeTypeEvidence::Typed(ref ann) if matches!(ann.as_ref(), CalcitTypeAnnotation::Number)
    ));

    let malformed_assert = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::AssertType, Arc::from("calcit.core")),
      Calcit::Number(1.0),
    ]);
    let uninferred = classify_node_evidence(&malformed_assert, &scope, None);
    assert!(
      matches!(uninferred, NodeTypeEvidence::Uninferred(_)),
      "expected Uninferred, got {uninferred:?}"
    );
    let error = validate(&malformed_assert, &[], &[]).expect_err("uninferred node must violate invariant (a)");
    assert!(
      error.msg.contains("(a) every checked node has a type or explicit Unknown"),
      "{}",
      error.msg
    );

    let dynamic_local = local("dyn-val", calcit::DYNAMIC_TYPE.clone());
    assert!(matches!(
      classify_node_evidence(&dynamic_local, &scope, None),
      NodeTypeEvidence::Typed(ref ann) if matches!(ann.as_ref(), CalcitTypeAnnotation::Dynamic)
    ));

    let dynamic_nth = Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeStructNth),
      local("dyn-val", calcit::DYNAMIC_TYPE.clone()),
      Calcit::Number(0.0),
    ]);
    assert!(matches!(
      classify_node_evidence(&dynamic_nth, &scope, None),
      NodeTypeEvidence::Typed(ref ann) if matches!(ann.as_ref(), CalcitTypeAnnotation::Dynamic)
    ));
    validate(&dynamic_nth, &[], &[]).expect("Typed(Dynamic) satisfies invariant (a)");

    let unjoined_if = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from("calcit.core")),
      Calcit::Bool(true),
      Calcit::Number(1.0),
      Calcit::new_str("mismatch"),
    ]);
    assert!(matches!(
      classify_node_evidence(&unjoined_if, &scope, None),
      NodeTypeEvidence::ExplicitUnknown(_)
    ));
    validate(&unjoined_if, &[], &[]).expect("explicit Unknown satisfies invariant (a)");
  }
}
