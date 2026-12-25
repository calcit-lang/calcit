use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::super::type_inference::async_invocation_result;
use super::super::{ScopeTypes, gen_check_warning_code_at_with_types_and_hint, resolve_type_value};
use super::*;
use crate::calcit::type_annotation::{TypeBoundaryReason, TypeProof, free_type_variable_names};
use crate::calcit::union_def::UnionMemberKind;
use crate::calcit::{
  self, Calcit, CalcitErr, CalcitErrKind, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, LocatedWarning, NodeLocation,
};
use crate::program;

// ---------------------------------------------------------------------------
// Return-type checking
// ---------------------------------------------------------------------------

/// Split `scope` into `(true_scope, false_scope)` using predicate narrowing from `condition`.
fn narrowed_if_scopes(condition: &Calcit, scope: &ScopeTypes) -> (ScopeTypes, ScopeTypes) {
  let narrowing = super::super::extract_predicate_bindings(condition, scope);
  let mut true_scope = scope.clone();
  if let Some((symbol, narrowed)) = narrowing.true_binding {
    true_scope.insert(symbol, narrowed);
  }
  let mut false_scope = scope.clone();
  if let Some((symbol, narrowed)) = narrowing.false_binding {
    false_scope.insert(symbol, narrowed);
  }
  (true_scope, false_scope)
}

/// Adopt a pending async value when checking an async function's return exit.
fn adopt_async_return_type(actual: Arc<CalcitTypeAnnotation>, async_invocation: bool) -> Arc<CalcitTypeAnnotation> {
  if async_invocation {
    async_invocation_result(actual.as_ref()).unwrap_or(actual)
  } else {
    actual
  }
}

/// Prove `actual` against `expected` without granting callee inference variables,
/// keeping lexical binders rigid.
fn rigid_return_proof(actual: &Arc<CalcitTypeAnnotation>, expected: &Arc<CalcitTypeAnnotation>, scope: &ScopeTypes) -> TypeProof {
  scope
    .call_type_proof(&[], std::slice::from_ref(expected), std::slice::from_ref(actual))
    .prove(actual, expected)
}

/// Extract return type hint from processed function body.
pub(crate) fn detect_return_type_hint_from_processed_body(processed_body: &[Calcit]) -> Arc<CalcitTypeAnnotation> {
  for form in processed_body {
    if let Some(hint) = CalcitTypeAnnotation::extract_return_type_from_hint_form(form) {
      return hint;
    }
  }
  crate::calcit::DYNAMIC_TYPE.clone()
}

/// Visit literal members under their expected contracts before a lossy join.
pub(super) fn collection_literal_matches(
  expr: &Calcit,
  expected: &CalcitTypeAnnotation,
  mut matches: impl FnMut(&Calcit, &CalcitTypeAnnotation) -> bool,
) -> Option<bool> {
  let Calcit::List(items) = expr else { return None };
  let mut expected = expected;
  while let CalcitTypeAnnotation::Nullable(inner) = expected {
    expected = inner;
  }
  let union_member = expected.resolve_to_union().and_then(|union| {
    let kind = match items.first()? {
      Calcit::Proc(CalcitProc::List) => UnionMemberKind::List,
      Calcit::Proc(CalcitProc::Set) => UnionMemberKind::Set,
      Calcit::Proc(CalcitProc::Ref) => UnionMemberKind::Ref,
      Calcit::Proc(CalcitProc::NativeMap) => UnionMemberKind::Map,
      _ => return None,
    };
    union
      .checked_members()
      .ok()?
      .into_iter()
      .find(|member| member.kind == kind)
      .map(|member| member.annotation)
  });
  if let Some(member) = &union_member {
    expected = member.as_ref();
  }
  let alias_schema = matches!(expected, CalcitTypeAnnotation::TypeRef(..))
    .then(|| expected.resolve_schema_alias())
    .flatten();
  if let Some(schema) = &alias_schema {
    expected = schema.as_ref();
  }
  match (items.first(), expected) {
    (Some(Calcit::Proc(CalcitProc::List)), CalcitTypeAnnotation::List(member))
    | (Some(Calcit::Proc(CalcitProc::Set)), CalcitTypeAnnotation::Set(member)) => {
      Some(items.iter().skip(1).all(|value| matches(value, member)))
    }
    (Some(Calcit::Proc(CalcitProc::List)), CalcitTypeAnnotation::Tuple(slots)) => {
      Some(items.len() - 1 == slots.len() && items.iter().skip(1).zip(slots.iter()).all(|(value, slot)| matches(value, slot)))
    }
    (Some(Calcit::Proc(CalcitProc::Ref)), CalcitTypeAnnotation::Ref(inner, _)) if items.len() == 2 => {
      Some(matches(items.get(1).unwrap(), inner))
    }
    (Some(Calcit::Proc(CalcitProc::NativeBufListNew)), CalcitTypeAnnotation::BufList(_)) if items.len() == 1 => Some(true),
    (Some(Calcit::Proc(CalcitProc::NativeMap)), CalcitTypeAnnotation::Map(key, value)) if (items.len() - 1).is_multiple_of(2) => Some(
      (1..items.len())
        .step_by(2)
        .all(|index| matches(items.get(index).unwrap(), key) && matches(items.get(index + 1).unwrap(), value)),
    ),
    _ => None,
  }
}

/// Reject known member contradictions without treating open evidence as proof.
pub(in super::super::super) fn expression_has_known_mismatch(
  expr: &Calcit,
  expected: &CalcitTypeAnnotation,
  scope: &ScopeTypes,
) -> bool {
  fn check(expr: &Calcit, expected: &CalcitTypeAnnotation, scope: &ScopeTypes, depth: usize) -> bool {
    if depth > 128 {
      return false;
    }
    if let Some(compatible) = collection_literal_matches(expr, expected, |value, contract| !check(value, contract, scope, depth + 1)) {
      return !compatible;
    }
    resolve_type_value(expr, scope).is_some_and(|actual| {
      actual.prove_with_bindings(expected, &mut HashMap::new()).is_mismatch() && !expression_is_proven_for(expr, expected, scope, false)
    })
  }
  check(expr, expected, scope, 0)
}

/// Check independent exits and literal members before a lossy synthesized join.
/// Evidence is local to the expected contract; inferred annotations stay intact.
/// Open generic contracts continue through the existing substitution checker.
pub(in super::super::super) fn expression_is_proven_for(
  expr: &Calcit,
  expected: &CalcitTypeAnnotation,
  scope: &ScopeTypes,
  async_invocation: bool,
) -> bool {
  struct ExpressionCheck {
    remaining: usize,
    contextual_calls: bool,
  }

  impl ExpressionCheck {
    /// Check one expression within the shared budget and lexical environment.
    /// Alias contracts are scoped evidence; only whole async returns adopt Promises.
    fn check<'a>(
      &mut self,
      expr: &Calcit,
      expected: &'a CalcitTypeAnnotation,
      scope: &ScopeTypes,
      aliases: &HashMap<Arc<str>, &'a CalcitTypeAnnotation>,
      async_invocation: bool,
      depth: usize,
    ) -> bool {
      if self.remaining == 0 || depth > 128 {
        return false;
      }
      self.remaining -= 1;
      if super::super::type_inference::expression_definitely_diverges(expr) {
        return true;
      }
      if let Calcit::Local(local) = expr
        && aliases.get(&local.sym).is_some_and(|contract| contract.is_proven_for(expected))
      {
        return true;
      }
      if let Calcit::List(items) = expr {
        match items.first() {
          Some(Calcit::Syntax(CalcitSyntax::If, _)) if matches!(items.len(), 3 | 4) => {
            // Each exit is proved under the same predicate narrowing that
            // preprocessing applied to that branch.
            let (true_scope, false_scope) = narrowed_if_scopes(items.get(1).unwrap(), scope);
            return self.check(items.get(2).unwrap(), expected, &true_scope, aliases, async_invocation, depth + 1)
              && self.check(
                items.get(3).unwrap_or(&Calcit::Unit),
                expected,
                &false_scope,
                aliases,
                async_invocation,
                depth + 1,
              );
          }
          Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
            let Some(Calcit::List(pair)) = items.get(1) else { return false };
            let (Some(Calcit::Local(local)), Some(value)) = (pair.first(), pair.get(1)) else {
              return false;
            };
            // Check the initializer in its parent environment. A shadowing
            // binding replaces prior proof even when its new type is Dynamic.
            let contextual_calls = self.contextual_calls;
            let preserves_body = items
              .iter()
              .skip(2)
              .all(|form| super::super::condition_evidence::preserves_locals(form, scope));
            // A contextual instantiation cannot retype a stored alias after an
            // effect may have changed it. Reuse predicate evidence lifetimes.
            self.contextual_calls = contextual_calls && preserves_body;
            let proven = self.check(value, expected, scope, aliases, false, depth + 1);
            self.contextual_calls = contextual_calls;
            let mut body_aliases = if preserves_body { aliases.clone() } else { HashMap::new() };
            body_aliases.remove(&local.sym);
            if proven && preserves_body {
              body_aliases.insert(local.sym.clone(), expected);
            }
            let mut body_scope = scope.clone();
            body_scope.insert(local.sym.clone(), local.type_info.clone());
            return self.check(
              items.get(items.len() - 1).unwrap(),
              expected,
              &body_scope,
              &body_aliases,
              async_invocation,
              depth + 1,
            );
          }
          Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
            let Some(branches) = super::super::type_inference::preprocessed_match_branches(items) else {
              return false;
            };
            if branches.is_empty() {
              return false;
            }
            return branches.into_iter().all(|(pattern, body)| {
              let mut branch_scope = scope.clone();
              super::super::type_inference::bind_pattern_scope(pattern, &mut branch_scope);
              let mut branch_aliases = aliases.clone();
              let mut pending = vec![pattern];
              while let Some(node) = pending.pop() {
                match node {
                  Calcit::Local(local) => {
                    branch_aliases.remove(&local.sym);
                  }
                  Calcit::List(nodes) => pending.extend(nodes.iter()),
                  _ => {}
                }
              }
              self.check(body, expected, &branch_scope, &branch_aliases, async_invocation, depth + 1)
            });
          }
          Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)) if !async_invocation => {
            if let Some(proven) = self.check_enum_literal(items, expected, scope, aliases, depth) {
              return proven;
            }
          }
          _ => {}
        }
      }
      // A generic struct literal is proved field by field against the declared
      // applied arguments, so an empty container field keeps the return binder
      // instead of turning it into Dynamic through constructor inference.
      if let Some(proven) = self.check_struct_literal(expr, expected, scope, aliases, depth) {
        return proven;
      }
      if self.contextual_calls && self.check_generic_call(expr, expected, scope, async_invocation) {
        return true;
      }
      // Check exits before restricting generic evidence: wrappers such as if
      // and let may return empty constructors without binding member variables.
      let empty_family = matches!(
        expected,
        CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::Set(_)
      ) && super::super::empty_container_has_no_type_evidence(expr, expected);
      if expected.contains_type_var() && !empty_family {
        // A host-nullable return accepts nil or a payload that proves the
        // same lexical contract, without binding its generic parameters.
        let CalcitTypeAnnotation::Nullable(payload) = expected else {
          return false;
        };
        return resolve_type_value(expr, scope).is_some_and(|actual| {
          let actual = adopt_async_return_type(actual, async_invocation);
          matches!(actual.as_ref(), CalcitTypeAnnotation::Nil)
            || rigid_proof(&actual, expected, scope)
            || rigid_proof(&actual, payload, scope)
        });
      }
      if let Some(proven) = collection_literal_matches(expr, expected, |value, contract| {
        self.check(value, contract, scope, aliases, false, depth + 1)
      }) {
        return proven;
      }
      let Some(actual) = resolve_type_value(expr, scope) else {
        return false;
      };
      let actual = adopt_async_return_type(actual, async_invocation);
      actual.is_proven_for(expected)
    }
  }

  impl ExpressionCheck {
    /// Instantiate only this call's binders from its result context, then
    /// recheck every input and bound before exporting any result evidence.
    fn check_generic_call(
      &mut self,
      expr: &Calcit,
      expected: &CalcitTypeAnnotation,
      scope: &ScopeTypes,
      async_invocation: bool,
    ) -> bool {
      let Calcit::List(items) = expr else { return false };
      let Some(signature) = items
        .first()
        .and_then(|head| resolve_type_value(head, scope))
        .and_then(|ty| ty.resolve_to_nonoptional_fn())
      else {
        return false;
      };
      if signature.generics.is_empty() || !signature.return_type.contains_type_var() {
        return false;
      }
      if !async_invocation
        && resolve_type_value(expr, scope).is_some_and(|actual| super::super::type_inference::is_pending_async_value(&actual))
      {
        return false;
      }
      let Ok((arguments, signature)) = super::super::expanded_call_contract(&signature, &items.drop_left()) else {
        return false;
      };
      let arity = signature.call_arity();
      if !arity.accepts(arguments.len()) {
        return false;
      }
      let Some(actual_types) = arguments
        .iter()
        .map(|arg| resolve_type_value(arg, scope))
        .collect::<Option<Vec<_>>>()
      else {
        return false;
      };
      let mut parameters = signature.arg_types.clone();
      parameters.extend(signature.rest_type.iter().cloned());
      parameters.push(signature.return_type.clone());
      let mut context = actual_types.clone();
      context.push(Arc::new(expected.clone()));
      let mut proof = scope.call_type_proof(&signature.generics, &parameters, &context);
      super::super::type_inference::prepare_generic_call_inputs(
        &mut proof,
        &signature.generics,
        &signature.arg_types,
        signature.rest_type.as_ref(),
        arguments
          .iter()
          .zip(&actual_types)
          .enumerate()
          .filter_map(|(index, (argument, actual))| {
            let parameter = signature.arg_types.get(index).or(signature.rest_type.as_ref())?;
            Some((argument, actual.as_ref(), parameter.as_ref()))
          }),
      );
      if !proof.prove(expected, &signature.return_type).is_proven() {
        return false;
      }
      for (index, actual) in actual_types.iter().enumerate() {
        let Some(parameter) = signature.arg_types.get(index).or(signature.rest_type.as_ref()) else {
          return false;
        };
        if !proof.prove(actual, parameter).is_proven() {
          return false;
        }
      }
      proof.prove_where_bounds(&signature.where_bounds, None).is_proven()
        && proof
          .result(&signature.return_type)
          .is_some_and(|actual| actual.is_proven_for(expected))
    }

    /// `None` leaves non-literals and non-generic expectations to the general proof.
    fn check_enum_literal<'a>(
      &mut self,
      items: &CalcitList,
      expected: &'a CalcitTypeAnnotation,
      scope: &ScopeTypes,
      aliases: &HashMap<Arc<str>, &'a CalcitTypeAnnotation>,
      depth: usize,
    ) -> Option<bool> {
      let args = match expected {
        CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) if !args.is_empty() => args,
        _ => return None,
      };
      let definition = super::super::type_inference::resolve_enum_value(items.get(1)?, scope)?;
      if definition.generics().len() != args.len() || !definition.where_bounds().is_empty() {
        return None;
      }
      let Calcit::Tag(tag) = items.get(2)? else { return None };
      let variant = definition.find_variant(tag)?;
      if variant.arity() != items.len() - 3 {
        return Some(false);
      }
      let candidate = CalcitTypeAnnotation::Enum(Arc::new(definition.clone()), args.clone());
      if !rigid_proof(&candidate, expected, scope) {
        return None;
      }
      let bindings = definition.generics().iter().cloned().zip(args.iter().cloned()).collect();
      Some(items.iter().skip(3).zip(variant.payload_types()).all(|(value, payload)| {
        let contract =
          super::super::type_inference::resolve_enum_payload_type(&definition, payload.clone()).substitute_type_vars(&bindings);
        self.check(value, &contract, scope, aliases, false, depth + 1)
          || resolve_type_value(value, scope).is_some_and(|actual| rigid_proof(&actual, &contract, scope))
      }))
    }

    fn check_struct_literal<'a>(
      &mut self,
      expr: &Calcit,
      expected: &'a CalcitTypeAnnotation,
      scope: &ScopeTypes,
      aliases: &HashMap<Arc<str>, &'a CalcitTypeAnnotation>,
      depth: usize,
    ) -> Option<bool> {
      let Calcit::List(items) = expr else { return None };
      if !matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStruct))) {
        return None;
      }
      let args = match expected {
        CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) if !args.is_empty() => args,
        _ => return None,
      };
      let prototype = super::super::type_inference::resolve_struct_value(items.get(1)?, scope)?;
      if prototype.struct_ref.generics.len() != args.len() {
        return None;
      }
      // Nominal identity and argument binders come from the existing relation;
      // only the field evidence below replaces the constructor's inference.
      let candidate = CalcitTypeAnnotation::Struct(prototype.struct_ref.clone(), args.clone());
      if !rigid_proof(&candidate, expected, scope) {
        return Some(false);
      }
      let values = super::super::type_inference::collect_struct_literal_values(items, &prototype)?;
      Some(values.iter().enumerate().all(|(index, value)| {
        let Some(field) = super::super::type_inference::resolve_struct_field_type_by_index(&candidate, index) else {
          return false;
        };
        self.check(value, &field, scope, aliases, false, depth + 1)
          || resolve_type_value(value, scope).is_some_and(|actual| rigid_proof(&actual, &field, scope))
      }))
    }
  }

  /// Prove without letting the expected side's binders absorb a producer type.
  fn rigid_proof(actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation, scope: &ScopeTypes) -> bool {
    rigid_return_proof(&Arc::new(actual.to_owned()), &Arc::new(expected.to_owned()), scope).is_proven()
  }

  ExpressionCheck {
    remaining: 16_384,
    contextual_calls: true,
  }
  .check(expr, expected, scope, &HashMap::new(), async_invocation, 0)
}

/// `set!` is the only operation that rebinds a lexical local (JS-FFI only). A
/// predicate guard says nothing about the value after such a write, so a
/// guarded branch that may write is left to the ordinary joined-type proof.
pub(in super::super::super) fn may_rebind_local(expr: &Calcit) -> bool {
  match expr {
    Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), "set!" | "calcit.js/set!"),
    Calcit::Import(import) => import.def.as_ref() == "set!",
    Calcit::List(items) => items.iter().any(may_rebind_local),
    Calcit::Fn { info, .. } => info.body.iter().any(may_rebind_local),
    _ => false,
  }
}

/// A kind predicate on a value typed by the function's own generic return
/// variable narrows that input inside the guarded branch, but it does not
/// instantiate the variable: after `(list? x)` with `x: 'T`, a fresh `[] |a`
/// is a list without being the list `'T` was bound to. Every exit therefore
/// still proves `'T` itself. Inside a guard, the guarded input and the local
/// aliases bound directly to it keep their identity, since preprocessing has
/// already recorded their narrowed kind on the nodes.
fn refined_generic_return_is_proven(
  expr: &Calcit,
  declared: &CalcitTypeAnnotation,
  scope: &ScopeTypes,
  identities: &HashSet<Arc<str>>,
  depth: usize,
) -> bool {
  let CalcitTypeAnnotation::TypeVar(variable) = declared else {
    return false;
  };
  if depth > 64 {
    return false;
  }
  if super::super::type_inference::expression_definitely_diverges(expr) {
    return true;
  }
  if let Calcit::Local(local) = expr
    && identities.contains(&local.sym)
  {
    return true;
  }
  if let Calcit::List(items) = expr {
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::If, _)) if matches!(items.len(), 3 | 4) => {
        let condition = items.get(1).unwrap();
        let refinement = super::super::kind_predicate_refinement(condition, scope)
          .filter(|(symbol, _)| matches!(scope.binding_type(symbol).map(|current| current.as_ref()), Some(CalcitTypeAnnotation::TypeVar(name)) if name == variable));
        let (true_scope, false_scope) = narrowed_if_scopes(condition, scope);
        let true_branch = items.get(2).unwrap();
        if refinement.is_some() && may_rebind_local(true_branch) {
          return false;
        }
        let true_proven = match refinement {
          Some((symbol, _)) => {
            let mut guarded = identities.clone();
            guarded.insert(symbol);
            refined_generic_return_is_proven(true_branch, declared, &true_scope, &guarded, depth + 1)
          }
          None => refined_generic_return_is_proven(true_branch, declared, &true_scope, identities, depth + 1),
        };
        return true_proven
          && refined_generic_return_is_proven(items.get(3).unwrap_or(&Calcit::Unit), declared, &false_scope, identities, depth + 1);
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
        if let Some(Calcit::List(pair)) = items.get(1)
          && let Some(Calcit::Local(local)) = pair.first()
        {
          // A binding only adds lexical evidence; the tail still owes the proof.
          // It keeps identity only when bound directly to an identity local,
          // and otherwise shadows any outer identity of the same name.
          let mut body_identities = identities.clone();
          body_identities.remove(&local.sym);
          if let Some(Calcit::Local(source)) = pair.get(1)
            && identities.contains(&source.sym)
          {
            body_identities.insert(local.sym.clone());
          }
          let mut body_scope = scope.clone();
          body_scope.insert(local.sym.clone(), local.type_info.clone());
          return refined_generic_return_is_proven(
            items.get(items.len() - 1).unwrap(),
            declared,
            &body_scope,
            &body_identities,
            depth + 1,
          );
        }
      }
      _ => {}
    }
  }
  // An unguarded exit keeps the variable rigid, as the independent return
  // proof does: a producer type must not bind the declared variable.
  resolve_type_value(expr, scope).is_some_and(|actual| rigid_return_proof(&actual, &Arc::new(declared.to_owned()), scope).is_proven())
}

/// A callback whose final expression is a `[]` literal of the expected tuple
/// arity returns that tuple positionally, e.g. `fn (pair) ([] k v)` passed to
/// `&map:map` proves `Tuple K2 V2` instead of the joined `List`. Only the
/// return slot changes; parameters keep their inferred types (#2561).
pub(in super::super::super) fn callback_tail_tuple_evidence(
  arg: &Calcit,
  actual_type: &Arc<CalcitTypeAnnotation>,
  expected_type: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (CalcitTypeAnnotation::Fn(expected), CalcitTypeAnnotation::Fn(actual), Calcit::List(callback)) =
    (expected_type, actual_type.as_ref(), arg)
  else {
    return None;
  };
  if !matches!(callback.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
    || !matches!(
      actual.return_type.as_ref(),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Dynamic
    )
  {
    return None;
  }
  let return_type = callback_tail_tuple(arg, expected.return_type.as_ref(), scope_types)?;
  let mut signature = actual.as_ref().clone();
  signature.return_type = return_type;
  Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature))))
}

/// Positional tuple evidence for an unhinted callback literal's final `[]`
/// expression.
pub(in super::super::super) fn callback_tail_tuple(
  callback: &Calcit,
  expected_return: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let Calcit::List(callback) = callback else { return None };
  if !matches!(callback.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
    return None;
  }
  // A `hint-fn` signature declares the return type explicitly; keep it so the
  // contract check can still report e.g. `-> List Dynamic` against a Tuple.
  // Preprocessing also inserts generated hints, which do not count.
  let explicit_hint = |form: &Calcit| matches!(form, Calcit::List(items) if matches!(items.call_kind(), crate::calcit::CalcitCallKind::TypedFnHint(_, false)));
  if callback.iter().skip(3).any(explicit_hint) {
    return None;
  }
  let tail = callback
    .iter()
    .skip(3)
    .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .last()?;
  tuple_literal_evidence(result_tail(tail), expected_return, scope_types)
}

/// Positional tuple evidence for an expression (unwrapping `&let` chains)
/// checked against an expected `Tuple` return type.
pub(in super::super::super) fn body_tail_tuple_evidence(
  expr: &Calcit,
  expected_return: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  tuple_literal_evidence(result_tail(expr), expected_return, scope_types)
}

/// The expression whose value a `&let` chain returns, so
/// `let[] (k v) pair $ [] k v` still exposes its final pair literal.
fn result_tail(mut expr: &Calcit) -> &Calcit {
  while let Calcit::List(items) = expr
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
    && items.len() > 2
    && let Some(last) = items.get(items.len() - 1)
  {
    expr = last;
  }
  expr
}

/// Positional tuple evidence for a returned value whose declared type carries
/// a tuple: a `[]` literal against `Tuple`, a callback literal against
/// `Fn (..) (-> (Tuple ..))`, or a list `map` with such a callback against
/// `List (Tuple ..)` (#2645).
fn return_tail_tuple_evidence(
  expr: &Calcit,
  actual_type: &Arc<CalcitTypeAnnotation>,
  expected: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // A plain alias such as `Vec3` for `Tuple Number Number Number` checks as
  // the schema it names.
  let alias_schema = matches!(expected, CalcitTypeAnnotation::TypeRef(..))
    .then(|| expected.resolve_schema_alias())
    .flatten();
  let expected = alias_schema.as_deref().unwrap_or(expected);
  match expected {
    CalcitTypeAnnotation::Tuple(_) => tuple_literal_evidence(expr, expected, scope_types),
    CalcitTypeAnnotation::Fn(_) => callback_tail_tuple_evidence(expr, actual_type, expected, scope_types),
    CalcitTypeAnnotation::List(item) if matches!(item.as_ref(), CalcitTypeAnnotation::Tuple(_)) => {
      if !matches!(actual_type.as_ref(), CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Dynamic) {
        return None;
      }
      let callback = list_map_callback(expr)?;
      let output = callback_tail_tuple(callback, item, scope_types)?;
      Some(Arc::new(CalcitTypeAnnotation::List(output)))
    }
    _ => None,
  }
}

/// The callback literal of a lowered list `map` call.
fn list_map_callback(expr: &Calcit) -> Option<&Calcit> {
  let Calcit::List(items) = expr else { return None };
  if items.len() != 3 {
    return None;
  }
  let is_list_map = match items.first()? {
    Calcit::Import(import) => import.ns.as_ref() == crate::calcit::CORE_NS && import.def.as_ref() == "&list:map",
    Calcit::Symbol { sym, .. } => sym.as_ref() == "&list:map",
    _ => false,
  };
  is_list_map.then(|| items.get(2)).flatten()
}

/// Check function return type matches declared return_type.
/// Positional evidence for a `[]` literal checked against a tuple, recursing
/// into nested tuple slots; other slots use ordinary inference.
fn tuple_literal_evidence(
  expr: &Calcit,
  expected: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let alias_schema = matches!(expected, CalcitTypeAnnotation::TypeRef(..))
    .then(|| expected.resolve_schema_alias())
    .flatten();
  let expected = alias_schema.as_deref().unwrap_or(expected);
  let (CalcitTypeAnnotation::Tuple(slots), Calcit::List(items)) = (expected, expr) else {
    return None;
  };
  if !matches!(items.first(), Some(Calcit::Proc(CalcitProc::List))) || items.len() - 1 != slots.len() {
    return None;
  }
  Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(
    items
      .iter()
      .skip(1)
      .zip(slots.iter())
      .map(|(item, slot)| {
        tuple_literal_evidence(item, slot, scope_types)
          .or_else(|| resolve_type_value(item, scope_types))
          .unwrap_or_else(|| crate::calcit::DYNAMIC_TYPE.clone())
      })
      .collect(),
  ))))
}

/// One value exit of a branching tail, with its own type when it has one.
struct BranchExit {
  location: Option<NodeLocation>,
  actual: Option<Arc<CalcitTypeAnnotation>>,
  proven: bool,
}

/// When an `if`/`cond`/`match` tail has no joined type, name each branch's
/// type instead of reporting the join as `unknown` (#2651). Only a tail whose
/// every value exit has a concrete type is described; an open or generic exit
/// keeps the generic unproven-return error.
fn branch_type_mismatch(
  last_expr: &Calcit,
  declared_return_type: &Arc<CalcitTypeAnnotation>,
  async_invocation: bool,
  scope_types: &ScopeTypes,
  recur_parameters: &[Arc<CalcitTypeAnnotation>],
  info: &CallTypeCheckInfo<'_>,
) -> Option<CalcitErr> {
  // A generic return keeps its relation diagnostics (E_FN_RETURN_UNPROVEN or
  // E_ERASED_GENERIC_RELATION); branch mismatch only names concrete contracts.
  if declared_return_type.contains_type_var() {
    return None;
  }
  let is_branching = |expr: &Calcit| matches!(expr, Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::If | CalcitSyntax::Match, _))));
  if !is_branching(result_tail(last_expr)) {
    return None;
  }
  let mut exits = Vec::new();
  super::super::type_inference::prove_function_value_exits(last_expr, scope_types, recur_parameters, &mut |exit, scope| {
    exits.push(BranchExit {
      location: exit.get_location(),
      // An async function adopts each pending exit, so name the adopted type
      // that the proof below checks.
      actual: resolve_type_value(exit, scope).map(|actual| adopt_async_return_type(actual, async_invocation)),
      proven: expression_is_proven_for(exit, declared_return_type, scope, async_invocation),
    });
    true
  })?;
  // An open or generic exit is unproven rather than mismatched.
  let concrete = |exit: &BranchExit| {
    exit
      .actual
      .as_ref()
      .is_some_and(|actual| !super::super::contains_dynamic_type(actual) && !actual.contains_type_var())
  };
  if exits.len() < 2 || !exits.iter().all(concrete) || exits.iter().all(|exit| exit.proven) {
    return None;
  }
  let (file_ns, def_name) = (info.file_ns, info.def_name);
  let expected = diagnostic_type_string(declared_return_type);
  let branches = exits
    .iter()
    .enumerate()
    .map(|(index, exit)| {
      let actual = diagnostic_type_string(exit.actual.as_deref().expect("every exit has a type"));
      let mark = if exit.proven { "" } else { " (does not satisfy the return type)" };
      let at = exit
        .location
        .as_ref()
        .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() == def_name && !location.coord.is_empty())
        .map(|location| {
          let coord = location.coord.iter().map(u16::to_string).collect::<Vec<_>>().join(".");
          format!(" at code@{coord}")
        })
        .unwrap_or_default();
      format!("branch {}{at}: `{actual}`{mark}", index + 1)
    })
    .collect::<Vec<_>>()
    .join(", ");
  let first_failed = exits.iter().find(|exit| !exit.proven);
  let location = first_failed
    .and_then(|exit| exit.location.clone())
    .filter(|location| location.ns.as_ref() == file_ns && location.def.as_ref() == def_name)
    .or_else(|| last_expr.get_location())
    .or_else(|| info.call_location.clone());
  let mut error = CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!("Function `{file_ns}/{def_name}` returns `{expected}`, but its branches have no common type: {branches}"),
    "E_FN_RETURN_TYPE_MISMATCH",
    &crate::call_stack::CallStackList::default(),
    location,
  );
  error.hint = Some(
    "Every branch of the returned `if`/`cond`/`match` must produce the declared return type. Convert the mismatched branch, or declare a union of the branch types as the return."
      .into(),
  );
  Some(error)
}

pub(crate) fn check_function_return_type(
  fn_body: &[Calcit],
  declared_return_type: &Arc<CalcitTypeAnnotation>,
  async_invocation: bool,
  scope_types: &ScopeTypes,
  recur_parameters: Option<&[Arc<CalcitTypeAnnotation>]>,
  info: CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> Result<(), CalcitErr> {
  let file_ns = info.file_ns;
  let def_name = info.def_name;
  let qualified_return = super::super::resolve_namespace_type_refs_for_body(declared_return_type.clone(), file_ns);
  let declared_return_type = &qualified_return;
  if matches!(**declared_return_type, CalcitTypeAnnotation::Dynamic) {
    return Ok(());
  }

  // Generated schema hints are metadata, just as in the runtime body. Check
  // the last executable expression rather than a trailing injected hint.
  let last_expr = fn_body
    .iter()
    .rev()
    .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .unwrap_or(&Calcit::Nil);

  // A proven raise exit produces no value that could violate the declaration.
  // This proves only the return obligation, never a concrete inferred value;
  // validated recur alone still cannot establish an independent return type.
  if super::super::type_inference::expression_definitely_diverges(last_expr) {
    return Ok(());
  }

  let actual_type = recur_parameters.map_or_else(
    || resolve_type_value(last_expr, scope_types),
    |parameters| super::super::type_inference::infer_function_exit_type(last_expr, scope_types, parameters),
  );
  let audit = super::super::REQUIRE_ASSERTION_PROOF.with(std::cell::Cell::get);
  let lexical_return = crate::calcit::type_annotation::has_lexical_type_variables(std::slice::from_ref(declared_return_type));
  let unproven = |actual: &str| {
    let location = last_expr
      .get_location()
      .filter(|location| {
        location.ns.as_ref() == file_ns
          && (location.def.as_ref() == def_name
            || info
              .call_location
              .as_ref()
              .is_some_and(|source| source.ns == location.ns && source.def == location.def))
      })
      .or_else(|| {
        // A lowered tail can lose its coordinate. The declaration still has
        // an exact source owner; never attribute its proof debt to a caller.
        program::lookup_def_code(file_ns, def_name)
          .map(|_| NodeLocation::new(Arc::from(file_ns), Arc::from(def_name), Arc::new(vec![])))
      })
      .or_else(|| info.call_location.clone());
    super::super::proof_provenance::attach(
      CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "Function `{file_ns}/{def_name}` has no independent return proof: expected `{}`, got `{actual}`; a declared return type is not a checked conversion",
          diagnostic_type_string(declared_return_type)
        ),
        "E_FN_RETURN_UNPROVEN",
        &crate::call_stack::CallStackList::default(),
        location,
      ),
      last_expr,
      scope_types,
    )
  };
  // Kind predicates refine a generic return before the lossy branch join.
  if refined_generic_return_is_proven(last_expr, declared_return_type, scope_types, &HashSet::new(), 0) {
    return Ok(());
  }
  let Some(actual_type) = actual_type else {
    // Branches may share no joined type while each one still proves the
    // declaration; reuse the same branch-wise proof as typed joins.
    let proven = expression_is_proven_for(last_expr, declared_return_type, scope_types, async_invocation);
    if (audit || lexical_return || super::super::strict_types_enabled())
      && !proven
      && let Some(err) = branch_type_mismatch(
        last_expr,
        declared_return_type,
        async_invocation,
        scope_types,
        recur_parameters.unwrap_or_default(),
        &info,
      )
    {
      return Err(err);
    }
    return if (audit || lexical_return) && !proven {
      Err(unproven("unknown"))
    } else {
      Ok(())
    };
  };
  // Async functions adopt a pending tail result; a synchronous function must
  // retain the pending wrapper rather than claim its logical result as a value.
  let actual_type = adopt_async_return_type(actual_type, async_invocation);
  // A heterogeneous literal infers as a List; against a declared tuple return,
  // its positions are the evidence, so generic slots keep their binders.
  let actual_type =
    return_tail_tuple_evidence(result_tail(last_expr), &actual_type, declared_return_type, scope_types).unwrap_or(actual_type);

  // Keep unproven boundaries on the existing migration path, but never let
  // an open callable hide a definite contradiction with the return contract.
  let mut bindings = HashMap::new();
  let proof = actual_type.prove_with_bindings(declared_return_type, &mut bindings);
  // Neither another lexical variable nor a concrete producer can specialize
  // an established return binder, even outside the independent-proof workflow.
  let rigid_return = lexical_return
    || (audit
      && bindings
        .values()
        .any(|binding| !matches!(binding.as_ref(), CalcitTypeAnnotation::Dynamic)));
  let proof = if rigid_return {
    // Recheck known substitutions without granting the return schema any
    // callee inference variables. Both concrete and lexical producer types
    // must not specialize a return variable. Empty constructors and branch
    // exits can still establish the relation below without using the join.
    rigid_return_proof(&actual_type, declared_return_type, scope_types)
  } else {
    proof
  };
  // With recur, the joined exit type can lose the declared nullable origin;
  // prove each value exit on its own and require at least one (#2073).
  let recursive_exits_proven = || {
    recur_parameters.is_some_and(|parameters| {
      super::super::type_inference::prove_function_value_exits(last_expr, scope_types, parameters, &mut |exit, scope| {
        expression_is_proven_for(exit, declared_return_type, scope, async_invocation)
      })
      .is_some_and(|value_exits| value_exits > 0)
    })
  };
  let proof = if !matches!(proof, TypeProof::Proven)
    && (expression_is_proven_for(last_expr, declared_return_type, scope_types, async_invocation) || recursive_exits_proven())
  {
    TypeProof::Proven
  } else {
    proof
  };
  if rigid_return
    && matches!(proof, TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable))
    && !free_type_variable_names(std::slice::from_ref(declared_return_type)).is_empty()
  {
    let mut error = unproven(&diagnostic_type_string(&actual_type));
    error.code = Some("E_ERASED_GENERIC_RELATION".to_owned());
    error.hint = Some("An independent return proof keeps lexical type variables rigid; a return declaration cannot specialize them using another variable or a concrete producer type. Separately declared lexical binders remain distinct even when their source names are identical.".into());
    return Err(error);
  }
  if (audit || lexical_return) && matches!(proof, TypeProof::NeedsBoundary(_)) {
    return Err(unproven(&diagnostic_type_string(actual_type.as_ref())));
  }
  let compatible = match proof {
    TypeProof::Proven => true,
    TypeProof::Mismatch => false,
    TypeProof::NeedsBoundary(_) => actual_type.compatible_with_bindings(declared_return_type, &mut bindings),
  };
  if !compatible {
    let expected_str = diagnostic_type_string(declared_return_type.as_ref());
    let actual_str = diagnostic_type_string(actual_type.as_ref());
    let return_context = format!("return schema of `{file_ns}/{def_name}`");
    let hint = type_mismatch_hint(declared_return_type.as_ref(), actual_type.as_ref(), Some(&return_context));
    gen_check_warning_code_at_with_types_and_hint(
      append_js_ffi_type_hint(
        format!("[Error] Function `{file_ns}/{def_name}` declares return type `{expected_str}`, but body returns `{actual_str}`"),
        declared_return_type,
        &actual_type,
      ),
      "E_FN_RETURN_TYPE_MISMATCH",
      file_ns,
      last_expr
        .get_location()
        .filter(|location| location.def.as_ref() != calcit::GENERATED_DEF)
        .or(info.call_location),
      expected_str,
      actual_str,
      hint,
      check_warnings,
    );
  }
  Ok(())
}
