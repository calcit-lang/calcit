//! Callback effect provenance tracking across `let`, `if`, `match`, `do`, and `set!`.

use std::collections::HashSet;
use std::sync::Arc;

use crate::calcit::{Calcit, CalcitLocal, CalcitSyntax, CalcitTypeAnnotation};

use super::core_scan::{lambda_declared_effects, lambda_explicit_fn_type, resolve_fn_in_ns};
use super::policies::{Effect, core_open_callback_slots, declared_effects};
use super::{BoundCallbackCoords, BoundCallbackEffects, Checker};

pub(super) fn effective_local_type<'a>(
  local: &'a CalcitLocal,
  scope_types: &'a super::super::ScopeTypes,
) -> &'a Arc<CalcitTypeAnnotation> {
  if matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
    scope_types.get(&local.sym).unwrap_or(&local.type_info)
  } else {
    &local.type_info
  }
}

pub(super) fn resolve_local_init_type(
  local: &CalcitLocal,
  init: &Calcit,
  scope_types: &super::super::ScopeTypes,
) -> Arc<CalcitTypeAnnotation> {
  if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
    local.type_info.clone()
  } else {
    super::super::type_inference::resolve_type_value(init, scope_types).unwrap_or_else(|| local.type_info.clone())
  }
}

fn match_branches_for_callbacks(items: &crate::calcit::CalcitList) -> Vec<(&Calcit, &Calcit)> {
  if let Some(branches) = super::super::type_inference::preprocessed_match_branches(items) {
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
  }
}

pub(super) fn collect_pattern_bound_names(pattern: &Calcit, out: &mut HashSet<Arc<str>>) {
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

pub(super) fn extend_unique_callback_effects(
  target: &mut BoundCallbackEffects,
  key: (Arc<str>, u16),
  effects: impl IntoIterator<Item = (Effect, String)>,
) {
  let mut iter = effects.into_iter().peekable();
  if iter.peek().is_none() {
    return;
  }
  let entry = target.entry(key).or_default();
  for effect_entry in iter {
    if !entry.contains(&effect_entry) {
      entry.push(effect_entry);
    }
  }
}

pub(super) fn merge_outer_callback_effects(
  target: &mut BoundCallbackEffects,
  inner: &BoundCallbackEffects,
  is_shadowed: impl Fn(&Arc<str>) -> bool,
) {
  for ((sym, idx), effects) in inner {
    if is_shadowed(sym) {
      continue;
    }
    extend_unique_callback_effects(target, (sym.clone(), *idx), effects.iter().cloned());
  }
}

pub(super) fn extend_unique_callback_coords(
  target: &mut BoundCallbackCoords,
  key: (Arc<str>, u16),
  coords: impl IntoIterator<Item = Vec<u16>>,
) {
  let mut iter = coords.into_iter().peekable();
  if iter.peek().is_none() {
    return;
  }
  let entry = target.entry(key).or_default();
  for coord in iter {
    if !entry.contains(&coord) {
      entry.push(coord);
    }
  }
}

pub(super) fn merge_outer_callback_coords(
  target: &mut BoundCallbackCoords,
  inner: &BoundCallbackCoords,
  is_shadowed: impl Fn(&Arc<str>) -> bool,
) {
  for ((sym, idx), coords) in inner {
    if is_shadowed(sym) {
      continue;
    }
    extend_unique_callback_coords(target, (sym.clone(), *idx), coords.iter().cloned());
  }
}

fn shadow_pattern_in_callback_scope(
  pattern: &Calcit,
  let_effects: &mut BoundCallbackEffects,
  scope_types: &mut super::super::ScopeTypes,
) {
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

impl Checker<'_> {
  pub(super) fn open_callback_slots_for_expr(&self, expr: &Calcit) -> Option<&'static [usize]> {
    match expr {
      Calcit::Local(local) => self.local_open_callback_slots.get(&(local.sym.clone(), local.idx)).copied(),
      other => {
        let slots = core_open_callback_slots(Some(other));
        (!slots.is_empty()).then_some(slots)
      }
    }
  }

  pub(super) fn local_schema_effects(&self, local: &CalcitLocal) -> HashSet<Effect> {
    self.local_schema_effects_in(local, &self.scope_types)
  }

  fn local_schema_effects_in(&self, local: &CalcitLocal, scope_types: &super::super::ScopeTypes) -> HashSet<Effect> {
    let type_info = effective_local_type(local, scope_types);
    resolve_fn_in_ns(self.ns, type_info)
      .map(|signature| declared_effects(&signature.features))
      .unwrap_or_default()
  }

  fn bind_let_callback_scope(
    &self,
    local: &CalcitLocal,
    init: &Calcit,
    outer_effects: &BoundCallbackEffects,
    outer_scope: &super::super::ScopeTypes,
    inner: &mut BoundCallbackEffects,
    inner_scope: &mut super::super::ScopeTypes,
  ) {
    let mut bound = Vec::new();
    let label = format!("`{}`", local.sym);
    for effect in resolve_fn_in_ns(self.ns, &local.type_info)
      .map(|signature| declared_effects(&signature.features))
      .unwrap_or_default()
    {
      bound.push((effect, label.clone()));
    }
    self.collect_callback_effects(init, outer_effects, outer_scope, &mut bound);
    inner.retain(|(name, _), _| name != &local.sym);
    inner.insert((local.sym.clone(), local.idx), bound);
    let init_type = resolve_local_init_type(local, init, outer_scope);
    inner_scope.insert(local.sym.clone(), init_type);
  }

  /// Collect source `fn-type` coordinates of local lambdas that `expr` may evaluate to,
  /// so calling `expr` or passing it to a `:pass` slot adds a local dependency edge for `fix`.
  pub(super) fn collect_callback_coords(&self, expr: &Calcit, let_coords: &BoundCallbackCoords, out: &mut Vec<Vec<u16>>) {
    match expr {
      Calcit::List(lambda) if matches!(lambda.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
        if let Some((_, Some(coord))) = lambda_explicit_fn_type(lambda, self.ns, self.def)
          && !out.contains(&coord)
        {
          out.push(coord);
        }
      }
      Calcit::Local(local) => {
        if let Some(bound) = let_coords.get(&(local.sym.clone(), local.idx)) {
          for coord in bound {
            if !out.contains(coord) {
              out.push(coord.clone());
            }
          }
        }
      }
      Calcit::List(items) => match items.first() {
        Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) => {
          if let Some((_, Some(coord))) = super::core_scan::assert_type_lambda_explicit_fn_type(items, self.ns, self.def) {
            if !out.contains(&coord) {
              out.push(coord);
            }
          } else if let Some(target) = items.get(1) {
            self.collect_callback_coords(target, let_coords, out);
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
          if let Some(then_branch) = items.get(2) {
            self.collect_callback_coords(then_branch, let_coords, out);
          }
          if let Some(else_branch) = items.get(3) {
            self.collect_callback_coords(else_branch, let_coords, out);
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
          let mut inner = let_coords.clone();
          if let Some(Calcit::List(binding)) = items.get(1)
            && let (Some(Calcit::Local(local)), Some(init)) = (binding.first(), binding.get(1))
          {
            let mut init_coords = Vec::new();
            self.collect_callback_coords(init, let_coords, &mut init_coords);
            inner.retain(|(name, _), _| name != &local.sym);
            if !init_coords.is_empty() {
              inner.insert((local.sym.clone(), local.idx), init_coords);
            }
          }
          if let Some(tail) = items.iter().last() {
            self.collect_callback_coords(tail, &inner, out);
          }
        }
        Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
          for (pattern, body) in match_branches_for_callbacks(items) {
            let mut arm_coords = let_coords.clone();
            let mut pattern_shadowed = HashSet::new();
            collect_pattern_bound_names(pattern, &mut pattern_shadowed);
            arm_coords.retain(|(name, _), _| !pattern_shadowed.contains(name));
            self.collect_callback_coords(body, &arm_coords, out);
          }
        }
        Some(Calcit::Import(import)) if import.ns.as_ref() == crate::calcit::CORE_NS && import.def.as_ref() == "do" => {
          if let Some(tail) = items.iter().last() {
            self.collect_callback_coords(tail, let_coords, out);
          }
        }
        _ => {}
      },
      _ => {}
    }
  }

  pub(super) fn collect_callback_effects(
    &self,
    expr: &Calcit,
    let_effects: &BoundCallbackEffects,
    scope_types: &super::super::ScopeTypes,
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
            let snapshot = inner.clone();
            self.bind_let_callback_scope(local, init, &snapshot, scope_types, &mut inner, &mut inner_scope);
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
          for (pattern, body) in match_branches_for_callbacks(items) {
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
          let result_type = super::super::type_inference::resolve_type_value(expr, scope_types)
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
  fn apply_callback_assignments(&self, stmt: &Calcit, let_effects: &mut BoundCallbackEffects, scope_types: &super::super::ScopeTypes) {
    let Calcit::List(items) = stmt else {
      return;
    };
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::HintFn | CalcitSyntax::Quote, _)) => {}
      Some(head) if super::super::is_local_assignment(head) => {
        if let (Some(Calcit::Local(target)), Some(rhs)) = (items.get(1), items.get(2)) {
          let mut rhs_effects = Vec::new();
          self.collect_callback_effects(rhs, let_effects, scope_types, &mut rhs_effects);
          extend_unique_callback_effects(let_effects, (target.sym.clone(), target.idx), rhs_effects);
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
          self.bind_let_callback_scope(local, init, let_effects, scope_types, &mut inner, &mut inner_scope);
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
        let base_effects = let_effects.clone();
        for (pattern, body) in match_branches_for_callbacks(items) {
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
}
