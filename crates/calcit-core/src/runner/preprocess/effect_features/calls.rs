//! Call-site, trait, method, import, and `:cases` overload effect propagation.

use std::collections::HashSet;
use std::sync::Arc;

use crate::calcit::{
  Calcit, CalcitFnTypeAnnotation, CalcitImport, CalcitProc, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation, MethodKind, NodeLocation,
};
use crate::program;

use super::callbacks::effective_local_type;
use super::core_scan::{
  assert_type_lambda_explicit_fn_type, body_hint_signature, core_def_effects, lambda_declared_effects, lambda_declared_signature,
  lambda_explicit_fn_type, lookup_non_core_import_schema, resolve_fn_in_ns, signature_slot_type,
};
use super::policies::{Effect, declared_effects, is_pass_slot, proc_effect, registered_effect, schema_effects};
use super::{Checker, Scope, ScopeTarget};

impl Checker<'_> {
  pub(super) fn record_local_dep(&mut self, scope: &Scope, coord: Vec<u16>) {
    let Some(summary) = self.summary.as_mut() else {
      return;
    };
    match &scope.target {
      ScopeTarget::Top => {
        summary.local_deps.insert(coord);
      }
      ScopeTarget::LocalFnType(outer_coord) => {
        if outer_coord != &coord {
          summary
            .local_fn_types
            .entry(outer_coord.clone())
            .or_default()
            .local_deps
            .insert(coord);
        }
      }
      ScopeTarget::UneditableLambda => {}
    }
  }

  fn record_callback_slot_constraint(&mut self, expr: &Calcit, slot_type: &CalcitTypeAnnotation) {
    let Calcit::List(items) = expr else {
      return;
    };
    // Unwrap `(Some (fn ...))` / `(Option :some (fn ...))` passed to an `Option (Fn ...)` slot.
    if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)))
      && matches!(items.get(2), Some(Calcit::Tag(tag)) if tag.ref_str() == "some")
      && let Some(inner_expr) = items.get(3)
    {
      let qualified = super::super::resolve_namespace_type_refs_for_body(Arc::new(slot_type.clone()), self.ns);
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&qualified);
      if let Some(payload_type) = expanded.option_payload() {
        self.record_callback_slot_constraint(inner_expr, payload_type.as_ref());
        return;
      }
    }
    let coord = match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => match lambda_explicit_fn_type(items, self.ns, self.def) {
        Some((_, Some(coord))) => coord,
        _ => return,
      },
      Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) => match assert_type_lambda_explicit_fn_type(items, self.ns, self.def) {
        Some((_, Some(coord))) => coord,
        _ => return,
      },
      _ => return,
    };
    let slot_fn = resolve_fn_in_ns(self.ns, &Arc::new(slot_type.clone()));
    let Some(slot_fn) = slot_fn else {
      return;
    };
    if slot_fn.is_pass_callback() {
      return;
    }
    let allows_state = slot_fn.features.iter().any(|tag| tag.ref_str() == "state");
    let allows_io = slot_fn.features.iter().any(|tag| tag.ref_str() == "io");
    self
      .slot_constraints
      .entry(coord.clone())
      .and_modify(|(prev_state, prev_io)| {
        *prev_state = *prev_state && allows_state;
        *prev_io = *prev_io && allows_io;
      })
      .or_insert((allows_state, allows_io));
    if let Some(summary) = self.summary.as_mut() {
      let entry = summary.local_fn_types.entry(coord).or_default();
      entry.slot_allows_state = Some(entry.slot_allows_state.map_or(allows_state, |prev| prev && allows_state));
      entry.slot_allows_io = Some(entry.slot_allows_io.map_or(allows_io, |prev| prev && allows_io));
    }
  }

  pub(super) fn record_struct_callback_slot_constraints(&mut self, items: &crate::calcit::CalcitList) {
    if items.len() < 4 {
      return;
    }
    let Some(proto_arg) = items.get(1) else {
      return;
    };
    let Some(struct_value) = super::super::type_inference::resolve_struct_value(proto_arg, &self.scope_types) else {
      return;
    };
    let pair_count = (items.len().saturating_sub(2)) / 2;
    for idx in 0..pair_count {
      let k_idx = idx * 2 + 2;
      let v_idx = k_idx + 1;
      let (Some(key), Some(value)) = (items.get(k_idx), items.get(v_idx)) else {
        continue;
      };
      let field_name = match key {
        Calcit::Tag(tag) => tag.ref_str(),
        Calcit::Symbol { sym, .. } | Calcit::Str(sym) => sym.as_ref(),
        _ => continue,
      };
      if let Some(pos) = struct_value.index_of(field_name)
        && let Some(field_type) = struct_value.struct_ref.field_types.get(pos)
      {
        self.record_callback_slot_constraint(value, field_type.as_ref());
      }
    }
  }

  pub(super) fn charge_primitive_effect(&mut self, scope: &Scope, effect: Effect, trigger: &str, near: Option<&NodeLocation>) {
    if effect == Effect::Io {
      self.note_ambient_io(scope, trigger, near);
    }
    self.require(scope, effect, trigger, near);
  }

  pub(super) fn charge_call_effects(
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
        if let Some((_, Some(coord))) = lambda_explicit_fn_type(callee, self.ns, self.def) {
          self.record_local_dep(scope, coord);
        }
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
        let mut coords = Vec::new();
        self.collect_callback_coords(callee_expr, &self.local_callback_coords, &mut coords);
        for coord in coords {
          self.record_local_dep(scope, coord);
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
    let selected = super::super::checked_call_contract::select_fn_case(&signature, callee_ns, &args_list, &self.scope_types);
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

  pub(super) fn charge_pass_signature_callbacks(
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
        if let Some(slot_type) = slot {
          self.record_callback_slot_constraint(arg, slot_type);
        }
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
      let mut coords = Vec::new();
      self.collect_callback_coords(arg, &self.local_callback_coords, &mut coords);
      for coord in coords {
        self.record_local_dep(scope, coord);
      }
    }
  }

  fn resolve_trait_for_call(&self, form: &Calcit) -> Option<Arc<CalcitTrait>> {
    match form {
      Calcit::Trait(trait_def) => Some(trait_def.clone()),
      Calcit::Import(import) => match program::lookup_runtime_ready(&import.ns, &import.def) {
        Some(Calcit::Trait(trait_def)) => Some(trait_def),
        Some(_) => None,
        None => match super::super::type_inference::resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
          Some(Calcit::Trait(trait_def)) => Some(trait_def),
          Some(_) => None,
          None => super::super::lookup_source_backed_trait_def(&import.ns, &import.def)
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

  pub(super) fn charge_trait_call_effects(&mut self, trait_args: &[&Calcit], scope: &Scope, near: Option<&NodeLocation>) {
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
        "read-text"
          | "write-text!"
          | "read-bytes"
          | "write-bytes!"
          | "exists?"
          | "create-dir-all!"
          | "remove-file!"
          | "rename!"
          | "read-dir"
          | "walk-dir"
      )
    {
      let trigger = format!("uses FsPath .{method_name}");
      self.charge_primitive_effect(scope, Effect::Io, &trigger, near);
    }
    let resolved = super::super::resolve_trait_method_type(declaring, method_type.clone());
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
      super::super::checked_call_contract::select_fn_case(&signature, trait_ns, &args_list, &self.scope_types)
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

  pub(super) fn charge_import_effects(&mut self, import: &CalcitImport, scope: &Scope, near: Option<&NodeLocation>) {
    self.charge_named_def_effects(&import.ns, &import.def, None, scope, near);
  }

  fn charge_named_def_effects(
    &mut self,
    ns: &Arc<str>,
    def: &Arc<str>,
    extra_body_effects: Option<HashSet<Effect>>,
    scope: &Scope,
    near: Option<&NodeLocation>,
  ) {
    let core = ns.as_ref() == crate::calcit::CORE_NS;
    let has_source = !core && program::has_def_code(ns, def);
    let declared = if core {
      core_def_effects(def)
    } else {
      if has_source && let Some(summary) = self.summary.as_mut() {
        match &scope.target {
          ScopeTarget::Top => {
            summary.deps.insert((ns.clone(), def.clone()));
          }
          ScopeTarget::LocalFnType(coord) => {
            summary
              .local_fn_types
              .entry(coord.clone())
              .or_default()
              .deps
              .insert((ns.clone(), def.clone()));
          }
          ScopeTarget::UneditableLambda => {}
        }
      }
      let mut effects = schema_effects(lookup_non_core_import_schema(ns, def).as_ref());
      if let Some(extra) = extra_body_effects {
        effects.extend(extra);
      }
      effects
    };
    if core && declared.contains(&Effect::Io) {
      self.note_ambient_io(scope, &format!("uses ambient host IO helper `{ns}/{def}`"), near);
    }
    self.via_dependency = has_source;
    for effect in [Effect::State, Effect::Io] {
      if declared.contains(&effect) {
        self.require(
          scope,
          effect,
          &format!("uses {ns}/{def}, which needs `:{}`", effect.feature()),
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
          self.charge_primitive_effect(scope, effect, &trigger, near);
        }
      }
      Calcit::Registered(name) => {
        if let Some(effect) = registered_effect(name) {
          let trigger = format!("uses `{name}`");
          self.charge_primitive_effect(scope, effect, &trigger, near);
        }
      }
      Calcit::Import(import) => {
        self.charge_import_effects(import, scope, near);
      }
      Calcit::Fn { info, .. } => {
        let extra = body_hint_signature(info.body.iter()).map(|sig| declared_effects(&sig.features));
        self.charge_named_def_effects(&info.def_ns, &info.name, extra, scope, near);
      }
      _ => {}
    }
    self.charge_pass_slot_callbacks(Some(entry), args, scope, near);
  }

  pub(super) fn charge_method_call_effects(
    &mut self,
    method_name: &str,
    receiver_hint: &Arc<CalcitTypeAnnotation>,
    args: &[&Calcit],
    scope: &Scope,
    near: Option<&NodeLocation>,
  ) -> bool {
    let receiver_type = args
      .first()
      .and_then(|receiver| super::super::type_inference::resolve_type_value(receiver, &self.scope_types))
      .filter(|resolved| !matches!(resolved.as_ref(), CalcitTypeAnnotation::Dynamic))
      .unwrap_or_else(|| receiver_hint.clone());
    if method_name == "deref" && matches!(receiver_type.as_ref(), CalcitTypeAnnotation::Ref(_, _)) {
      self.check_ref_target(args.first().copied(), ".deref", scope, near);
      return true;
    }
    if matches!(receiver_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return false;
    }
    if let Some(impls) = super::super::get_impls_from_type(receiver_type.as_ref()) {
      if let super::super::ImplMethodResolution::Selected(candidate) =
        super::super::resolve_impl_method(receiver_type.as_ref(), &impls, method_name)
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
    if let Some(traits) = super::super::trait_list_for_receiver(receiver_type.as_ref(), &self.scope_types)
      && let super::super::TraitMethodResolution::Selected(candidate) = super::super::resolve_trait_method(&traits, method_name)
    {
      self.charge_trait_declaring_effects(candidate.trait_def.as_ref(), method_name, &candidate.method_type, args, scope, near);
    }
    false
  }

  fn resolve_expr_fn_signature(&self, expr: &Calcit, scope_types: &super::super::ScopeTypes) -> Option<Arc<CalcitFnTypeAnnotation>> {
    super::super::type_inference::resolve_type_value(expr, scope_types)
      .filter(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic))
      .and_then(|ty| resolve_fn_in_ns(self.ns, &ty))
  }

  /// The declared signature of the callable at `head`: a core function or proc,
  /// project definition, local binding, inline lambda, or direct `Fn`.
  pub(super) fn callee_signature(&self, head: Option<&Calcit>) -> Option<Arc<CalcitFnTypeAnnotation>> {
    self.callee_signature_in(head, &self.scope_types)
  }

  pub(super) fn callee_signature_in(
    &self,
    head: Option<&Calcit>,
    scope_types: &super::super::ScopeTypes,
  ) -> Option<Arc<CalcitFnTypeAnnotation>> {
    let def = match head? {
      Calcit::Import(import) if import.ns.as_ref() != crate::calcit::CORE_NS => {
        return lookup_non_core_import_schema(&import.ns, &import.def).resolve_to_fn();
      }
      Calcit::Import(import) => import.def.to_string(),
      Calcit::Local(local) => {
        let type_info = effective_local_type(local, scope_types);
        return resolve_fn_in_ns(self.ns, type_info);
      }
      Calcit::List(lambda) if matches!(lambda.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
        return lambda_declared_signature(lambda);
      }
      Calcit::List(items) => {
        if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _))) && items.len() >= 3 {
          let expr = head.expect("matched Some");
          return self.resolve_expr_fn_signature(expr, scope_types);
        }
        if let Some(Calcit::Import(import)) = items.first()
          && import.ns.as_ref() == crate::calcit::CORE_NS
          && import.def.as_ref() == "do"
        {
          let tail = (items.len() >= 2).then(|| &items[items.len() - 1]);
          return tail.and_then(|expr| {
            self
              .resolve_expr_fn_signature(expr, scope_types)
              .or_else(|| self.callee_signature_in(Some(expr), scope_types))
          });
        }
        let expr = head.expect("matched Some");
        if let Some(sig) = self.resolve_expr_fn_signature(expr, scope_types) {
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
