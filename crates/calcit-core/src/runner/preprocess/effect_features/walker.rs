//! AST traversal, lexical scoping, and Ref / local-call checking for effect analysis.

use std::collections::HashSet;
use std::sync::Arc;

use crate::calcit::{Calcit, CalcitLocal, CalcitProc, CalcitSyntax, MethodKind, NodeLocation};

use super::callbacks::{
  collect_pattern_bound_names, extend_unique_callback_coords, extend_unique_callback_effects, merge_outer_callback_coords,
  merge_outer_callback_effects, resolve_local_init_type,
};
use super::core_scan::{lambda_declared_effects, lambda_declared_signature, lambda_explicit_fn_type};
use super::policies::{
  DBG_PRINT_DEF, Effect, declared_effects, import_trap_reason, is_ref_constructor, method_trap_reason, proc_effect, proc_trap_reason,
  registered_effect,
};
use super::{Checker, Scope, ScopeTarget};

impl Checker<'_> {
  pub(super) fn walk(&mut self, form: &Calcit, scope: &Scope, near: Option<&NodeLocation>) {
    match form {
      Calcit::Proc(proc) => {
        if let Some(reason) = proc_trap_reason(proc) {
          self.note_trap(scope, reason, near);
        }
        if let Some(effect) = proc_effect(proc) {
          let trigger = format!("uses `{proc}`");
          self.charge_primitive_effect(scope, effect, &trigger, near);
        }
      }
      Calcit::Registered(name) => {
        if self.failure_report && name.as_ref() == "eprintln" {
          return;
        }
        if let Some(effect) = registered_effect(name) {
          let trigger = format!("uses `{name}`");
          self.charge_primitive_effect(scope, effect, &trigger, near);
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
      Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) => {
        if let Some(Calcit::List(lambda_items)) = items.get(1)
          && matches!(lambda_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
        {
          let explicit_the = if lambda_explicit_fn_type(lambda_items, self.ns, self.def).is_none() {
            lambda_declared_signature(lambda_items).map(|sig| {
              let coord = items
                .get(2)
                .and_then(|type_form| common_source_coord_prefix(&items[1], type_form, self.ns, self.def));
              (sig, coord)
            })
          } else {
            None
          };
          self.walk_lambda_with_explicit(lambda_items, scope, near, explicit_the);
        } else if let Some(target) = items.get(1) {
          self.walk(target, scope, near);
        }
      }
      Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => self.walk_lambda(items, scope, near),
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
        // Local Ref, HOF-alias, callback-effect, and type bindings only belong
        // inside their own lexical body; restore the outer state on exit so
        // inner defs do not leak into outer same-named locals while retaining
        // `set!` updates to outer unshadowed bindings.
        let mut saved = self.snapshot_lexical_state();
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
          let mut init_callback_coords = Vec::new();
          self.collect_callback_coords(init, &self.local_callback_coords, &mut init_callback_coords);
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
          if !init_callback_coords.is_empty() {
            self
              .local_callback_coords
              .insert((local.sym.clone(), local.idx), init_callback_coords);
          }
          let init_type = resolve_local_init_type(local, init, &self.scope_types);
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
        merge_outer_callback_effects(&mut saved.local_callback_effects, &self.local_callback_effects, |sym| {
          shadowed_sym.as_ref() == Some(sym)
        });
        merge_outer_callback_coords(&mut saved.local_callback_coords, &self.local_callback_coords, |sym| {
          shadowed_sym.as_ref() == Some(sym)
        });
        self.restore_lexical_state(saved);
      }
      Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
        if let Some(scrutinee) = items.get(1) {
          self.walk(scrutinee, scope, near);
        }
        if let Some(branches) = super::super::type_inference::preprocessed_match_branches(items) {
          let mut base = self.snapshot_lexical_state();
          let mut merged_callbacks = base.local_callback_effects.clone();
          let mut merged_coords = base.local_callback_coords.clone();
          for (pattern, body) in branches {
            self.reset_lexical_state_from(&base);
            let mut pattern_shadowed = HashSet::new();
            collect_pattern_bound_names(pattern, &mut pattern_shadowed);
            self.bind_match_pattern_locals(pattern);
            self.walk(body, scope, near);
            merge_outer_callback_effects(&mut merged_callbacks, &self.local_callback_effects, |sym| {
              pattern_shadowed.contains(sym)
            });
            merge_outer_callback_coords(&mut merged_coords, &self.local_callback_coords, |sym| {
              pattern_shadowed.contains(sym)
            });
          }
          base.local_callback_effects = merged_callbacks;
          base.local_callback_coords = merged_coords;
          self.restore_lexical_state(base);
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
      Some(Calcit::Proc(CalcitProc::NativeStruct)) => {
        self.record_struct_callback_slot_constraints(items);
        let call_args: Vec<&Calcit> = items.iter().skip(1).collect();
        self.charge_call_effects(items.first(), &call_args, false, scope, near);
        for item in items.iter() {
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
      Some(head) if super::super::is_local_assignment(head) && matches!(items.get(1), Some(Calcit::Local(_))) => {
        if let (Some(Calcit::Local(target)), Some(rhs)) = (items.get(1), items.get(2)) {
          let mut rhs_effects = Vec::new();
          self.collect_callback_effects(rhs, &self.local_callback_effects, &self.scope_types, &mut rhs_effects);
          extend_unique_callback_effects(&mut self.local_callback_effects, (target.sym.clone(), target.idx), rhs_effects);
          let mut rhs_coords = Vec::new();
          self.collect_callback_coords(rhs, &self.local_callback_coords, &mut rhs_coords);
          extend_unique_callback_coords(&mut self.local_callback_coords, (target.sym.clone(), target.idx), rhs_coords);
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
    self.local_callback_coords.retain(|(name, _), _| name != sym);
  }

  /// A nested function keeps the enclosing scope unless it carries an explicit
  /// source-written `fn-type` signature (or a `(the (Fn ...) $ fn ...)` wrapper
  /// / hint declaring `:state` / `:io`); then its body is checked against that declaration.
  fn walk_lambda(&mut self, items: &crate::calcit::CalcitList, scope: &Scope, near: Option<&NodeLocation>) {
    self.walk_lambda_with_explicit(items, scope, near, None);
  }

  fn walk_lambda_with_explicit(
    &mut self,
    items: &crate::calcit::CalcitList,
    scope: &Scope,
    near: Option<&NodeLocation>,
    explicit_override: Option<(Arc<crate::calcit::CalcitFnTypeAnnotation>, Option<Vec<u16>>)>,
  ) {
    // Parameters shadow outer local Refs and types of the same name inside the body.
    let saved = self.snapshot_lexical_state();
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
    let body = items.iter().skip(3);
    let own_scope = if let Some((sig, hint_coord)) = explicit_override.or_else(|| lambda_explicit_fn_type(items, self.ns, self.def)) {
      let declared = declared_effects(&sig.features);
      let slot_expects_effect = hint_coord
        .as_ref()
        .and_then(|coord| self.slot_constraints.get(coord))
        .is_some_and(|&(allows_state, allows_io)| allows_state || allows_io);
      if !declared.is_empty() || slot_expects_effect {
        let target = if let Some(coord) = hint_coord {
          if let Some(summary) = self.summary.as_mut() {
            let entry = summary.local_fn_types.entry(coord.clone()).or_default();
            entry.declared_state = declared.contains(&Effect::State);
            entry.declared_io = declared.contains(&Effect::Io);
          }
          ScopeTarget::LocalFnType(coord)
        } else {
          ScopeTarget::UneditableLambda
        };
        Some((declared, target))
      } else {
        None
      }
    } else {
      let own = lambda_declared_effects(items);
      (!own.is_empty()).then_some((own, ScopeTarget::UneditableLambda))
    };
    match own_scope {
      Some((declared, target)) => {
        let name = match items.get(1) {
          Some(Calcit::Symbol { sym, .. }) => sym.to_string(),
          _ => String::from("fn"),
        };
        let inner = Scope {
          owner: format!("{} (lambda `{name}`)", scope.owner),
          declared,
          target,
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
    self.restore_lexical_state(saved);
  }

  pub(super) fn check_ref_target(&mut self, target: Option<&Calcit>, operation: &str, scope: &Scope, near: Option<&NodeLocation>) {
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

  pub(super) fn check_local_call(&mut self, local: &CalcitLocal, scope: &Scope, near: Option<&NodeLocation>) {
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
    if let Some(coords) = self.local_callback_coords.get(&(local.sym.clone(), local.idx)).cloned() {
      for coord in coords {
        self.record_local_dep(scope, coord);
      }
    }
  }
}

fn find_source_coord(form: &Calcit, current_ns: &str, current_def: &str) -> Option<Vec<u16>> {
  if let Some(loc) = form.get_location()
    && loc.ns.as_ref() == current_ns
    && loc.def.as_ref() == current_def
    && !loc.coord.is_empty()
  {
    return Some(loc.coord.as_ref().clone());
  }
  if let Calcit::List(items) = form {
    for item in items.iter() {
      if let Some(found) = find_source_coord(item, current_ns, current_def) {
        return Some(found);
      }
    }
  }
  None
}

fn common_source_coord_prefix(lhs: &Calcit, rhs: &Calcit, current_ns: &str, current_def: &str) -> Option<Vec<u16>> {
  let left = find_source_coord(lhs, current_ns, current_def)?;
  let right = find_source_coord(rhs, current_ns, current_def)?;
  let prefix: Vec<u16> = left.iter().zip(right.iter()).take_while(|(a, b)| a == b).map(|(a, _)| *a).collect();
  (!prefix.is_empty()).then_some(prefix)
}
